//! End-to-end tests of the `nanoflash` command.

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../nanoflash/tests/layouts")
        .join(name)
}

fn run(arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nanoflash"))
        .args(arguments)
        .output()
        .expect("the nanoflash binary runs")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn path_text(path: &Path) -> &str {
    path.to_str().expect("UTF-8 path")
}

const ESP32: &str = "esp32-s3-8mb.toml";

#[test]
fn check_prints_the_table() {
    let layout = fixture(ESP32);
    let output = run(&["layout", "check", path_text(&layout)]);
    assert_eq!(output.status.code(), Some(0));
    let stdout = text(&output.stdout);
    assert!(
        stdout.starts_with("flash 8 MiB (0x800000), unallocated "),
        "{stdout}"
    );
    assert!(stdout.contains("application"), "{stdout}");
    assert!(stdout.contains("0x20000"), "{stdout}");
    assert!(stdout.contains("partition-table"), "{stdout}");
    assert!(stdout.contains("headroom"), "{stdout}");
}

#[test]
fn check_json_is_one_document() {
    let layout = fixture(ESP32);
    let output = run(&["layout", "check", path_text(&layout), "--json"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stderr.is_empty());
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["ok"], true);
    assert_eq!(
        document["report"]["partitions"].as_array().unwrap().len(),
        8
    );
}

fn write_overlapping_layout(directory: &Path) -> PathBuf {
    let path = directory.join("overlap.toml");
    fs::write(
        &path,
        "[flash]\nsize = \"1 MiB\"\nalignment = \"4 KiB\"\n\n\
         [[partition]]\nname = \"a\"\nrole = \"firmware\"\noffset = 0\nsize = \"64 KiB\"\n\n\
         [[partition]]\nname = \"b\"\nrole = \"storage\"\noffset = 0x8000\nsize = \"64 KiB\"\n",
    )
    .unwrap();
    path
}

#[test]
fn check_fails_on_overlap_with_exit_code_1() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let layout = write_overlapping_layout(directory.path());
    let output = run(&["layout", "check", path_text(&layout)]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = text(&output.stderr);
    assert!(stderr.contains("error: "), "{stderr}");
    assert!(stderr.contains("overlap"), "{stderr}");
    assert!(
        stderr
            .trim_end()
            .ends_with("error: the layout has 1 problem(s)"),
        "{stderr}"
    );

    let output = run(&["layout", "check", path_text(&layout), "--json"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty());
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["ok"], false);
    assert_eq!(document["errors"][0]["kind"], "overlap");
    assert!(
        document["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("overlap")
    );
}

fn image_of(directory: &Path, size: usize) -> PathBuf {
    let path = directory.join("image.bin");
    fs::write(&path, vec![0u8; size]).unwrap();
    path
}

#[test]
fn check_image_headroom() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let image = image_of(directory.path(), 0xC0000);
    let layout = fixture(ESP32);
    let argument = format!("application={}", path_text(&image));
    let output = run(&["layout", "check", path_text(&layout), "--image", &argument]);
    assert_eq!(output.status.code(), Some(0));
    assert!(
        text(&output.stdout).contains("256 KiB (25%)"),
        "{}",
        text(&output.stdout)
    );
}

#[test]
fn image_too_large_fails() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let image = image_of(directory.path(), 0x100001);
    let layout = fixture(ESP32);
    let argument = format!("application={}", path_text(&image));
    let output = run(&[
        "layout",
        "check",
        path_text(&layout),
        "--image",
        &argument,
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(1));
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["errors"][0]["kind"], "image-too-large");
}

#[test]
fn bad_image_argument() {
    let layout = fixture(ESP32);
    let output = run(&[
        "layout",
        "check",
        path_text(&layout),
        "--image",
        "application",
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        text(&output.stderr).contains("PARTITION=FILE"),
        "{}",
        text(&output.stderr)
    );

    let output = run(&[
        "layout",
        "check",
        path_text(&layout),
        "--image",
        "application",
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(1));
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["errors"][0]["kind"], "input");
}

#[test]
fn missing_layout_file_is_an_input_error() {
    let output = run(&["layout", "check", "/nonexistent/layout.toml"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).starts_with("error: "));
}

#[test]
fn write_espressif_is_0xc00_bytes() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let output_path = directory.path().join("table.bin");
    let layout = fixture(ESP32);
    let output = run(&[
        "layout",
        "write",
        path_text(&layout),
        "--format",
        "espressif",
        "--output",
        path_text(&output_path),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(fs::read(&output_path).unwrap().len(), 0xC00);
    assert!(
        text(&output.stdout).contains("(3072 bytes)"),
        "{}",
        text(&output.stdout)
    );
}

#[test]
fn write_mbr_is_512_bytes() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let output_path = directory.path().join("mbr.bin");
    let layout = fixture("sd-card.toml");
    let output = run(&[
        "layout",
        "write",
        path_text(&layout),
        "--format",
        "mbr",
        "--output",
        path_text(&output_path),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(fs::read(&output_path).unwrap().len(), 512);
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["ok"], true);
    assert_eq!(document["bytes"], 512);
}

#[test]
fn write_constants_matches_the_library() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let output_path = directory.path().join("constants.rs");
    let layout = fixture(ESP32);
    let output = run(&[
        "layout",
        "write",
        path_text(&layout),
        "--format",
        "constants",
        "--output",
        path_text(&output_path),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let resolved = nanoflash::layout::Layout::from_toml(&fs::read_to_string(&layout).unwrap())
        .unwrap()
        .resolve()
        .unwrap();
    let expected = nanoflash::table::linker::rust_constants(&resolved).unwrap();
    assert_eq!(fs::read_to_string(&output_path).unwrap(), expected);
}

#[test]
fn write_linker_regions() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let output_path = directory.path().join("memory.x");
    let layout = fixture("nrf52840-arduino.toml");
    let output = run(&[
        "layout",
        "write",
        path_text(&layout),
        "--format",
        "linker",
        "--output",
        path_text(&output_path),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(fs::read_to_string(&output_path).unwrap().contains("MEMORY"));
    assert!(
        text(&output.stdout).starts_with("wrote linker output to "),
        "{}",
        text(&output.stdout)
    );
}

#[test]
fn bad_format_exits_1_with_json_when_asked() {
    let layout = fixture(ESP32);
    let arguments = [
        "layout",
        "write",
        path_text(&layout),
        "--format",
        "bogus",
        "--output",
        "x",
    ];
    let output = run(&arguments);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(
        text(&output.stderr).contains("bogus"),
        "{}",
        text(&output.stderr)
    );

    let mut with_json = arguments.to_vec();
    with_json.push("--json");
    let output = run(&with_json);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty());
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["ok"], false);
    assert_eq!(document["errors"].as_array().unwrap().len(), 1);
    assert_eq!(document["errors"][0]["kind"], "input");
    let message = document["errors"][0]["message"].as_str().unwrap();
    assert!(
        message.contains("bogus") && !message.contains('\u{1b}'),
        "{message}"
    );
}

#[test]
fn bad_format_lists_the_possible_values_and_the_help_hint() {
    let layout = fixture(ESP32);
    let arguments = [
        "layout",
        "write",
        path_text(&layout),
        "--format",
        "bogus",
        "--output",
        "x",
    ];
    let output = run(&arguments);
    assert_eq!(output.status.code(), Some(1));
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("[possible values: espressif, mbr, linker, constants]"),
        "{stderr}"
    );
    assert!(stderr.contains("\nUsage: nanoflash"), "{stderr}");
    assert!(
        stderr.ends_with("For more information, try '--help'.\n"),
        "{stderr}"
    );

    let mut with_json = arguments.to_vec();
    with_json.push("--json");
    let output = run(&with_json);
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    let message = document["errors"][0]["message"].as_str().unwrap();
    assert!(message.contains("possible values"), "{message}");
    assert!(
        !message.contains("Usage:") && !message.contains("--help"),
        "{message}"
    );
}

#[test]
fn help_and_version_exit_0() {
    for argument in ["--help", "--version"] {
        let output = run(&[argument]);
        assert_eq!(output.status.code(), Some(0), "{argument}");
        assert!(!output.stdout.is_empty());
    }
}

#[test]
fn image_directory_is_rejected() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let layout = fixture(ESP32);
    let argument = format!("application={}", path_text(directory.path()));
    let output = run(&["layout", "check", path_text(&layout), "--image", &argument]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = text(&output.stderr);
    assert!(stderr.contains("not a regular file"), "{stderr}");
    assert!(stderr.contains(path_text(directory.path())), "{stderr}");
}

#[test]
fn closed_stdout_does_not_panic() {
    let layout = fixture(ESP32);
    let mut child = Command::new(env!("CARGO_BIN_EXE_nanoflash"))
        .args(["layout", "check", path_text(&layout)])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(0));
}

#[test]
fn write_table_error_exits_1() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let output_path = directory.path().join("mbr.bin");
    let layout = fixture(ESP32);
    let output = run(&[
        "layout",
        "write",
        path_text(&layout),
        "--format",
        "mbr",
        "--output",
        path_text(&output_path),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(1));
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["ok"], false);
    assert!(document["errors"][0]["writer"].is_string());
    assert!(!output_path.exists());
}

// Flashing, detecting, merging images and checking a layout against a manifest.

use nanoflash::testing::{Event, HostToken, Transcript};

fn boards(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../nanoflash/tests/boards")
        .join(name)
}

fn transcript_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../nanoflash/tests/transcripts/espressif")
        .join(name)
}

fn images(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../nanoflash/tests/images")
        .join(name)
}

const USB_BOARD: &str = "esp32-s3-usb.toml";

fn flash_replaying(transcript: &str, extra: &[&str]) -> Output {
    flash_replaying_board(USB_BOARD, transcript, extra)
}

fn flash_replaying_board(board: &str, transcript: &str, extra: &[&str]) -> Output {
    let board = boards(board);
    let transcript = transcript_path(transcript);
    let mut arguments = vec![
        "flash",
        "--board",
        path_text(&board),
        "--replay",
        path_text(&transcript),
    ];
    arguments.extend_from_slice(extra);
    run(&arguments)
}

fn document(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {}", text(&output.stdout)))
}

#[test]
fn flash_replays_a_transcript() {
    let output = flash_replaying("flash-esp32s3-usb.transcript", &["--json"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
    let document = document(&output);
    assert_eq!(document["ok"], true);
    assert_eq!(document["report"]["verified"], true);
    assert_eq!(document["report"]["images"].as_array().unwrap().len(), 3);
}

#[test]
fn flash_prints_the_result_for_humans() {
    let output = flash_replaying("flash-esp32s3-usb.transcript", &[]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(
        stdout.starts_with("flashed esp32-s3-devkitc (esp32-s3, 8 MiB)\n"),
        "{stdout}"
    );
    assert!(
        stdout.contains("  0x20000  application  8 KiB\n"),
        "{stdout}"
    );
    assert!(stdout.ends_with("verified\n"), "{stdout}");
    let stderr = text(&output.stderr);
    assert!(stderr.contains("connecting\n"), "{stderr}");
    assert!(stderr.contains("writing"), "{stderr}");
    assert!(stderr.contains("verifying\n"), "{stderr}");
    assert!(stderr.contains("resetting\n"), "{stderr}");
}

#[test]
fn flash_progress_as_json_lines() {
    let output = flash_replaying("flash-esp32s3-usb.transcript", &["--progress", "json"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let stderr = text(&output.stderr);
    assert!(!stderr.is_empty());
    for line in stderr.lines() {
        let event: Value = serde_json::from_str(line).unwrap();
        assert!(event["stage"].is_string(), "{line}");
    }
}

/// A partition table of 0xC00 bytes, one partition and the end, that no flash of these tests
/// holds.
fn partition_table_file(directory: &Path) -> PathBuf {
    let path = directory.join("partition-table.bin");
    let mut table = [0xFF; 0xC00];
    table[..32].fill(0);
    table[..2].copy_from_slice(&[0xAA, 0x50]);
    std::fs::write(&path, table).unwrap();
    path
}

#[test]
fn a_different_partition_table_exits_2_and_writes_nothing() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let table = partition_table_file(directory.path());
    let output = flash_replaying_board(
        "esp32-s3-application.json",
        "flash-wrong-partition-table.transcript",
        &["--json", "--expect-partition-table", path_text(&table)],
    );
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
    let document = document(&output);
    assert_eq!(document["errors"][0]["kind"], "wrong-partition-table");
    assert_eq!(document["errors"][0]["class"], "device");
    assert_eq!(document["errors"][0]["offset"], 0x8000);
}

#[test]
fn a_layout_with_another_partition_table_exits_1() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let table = partition_table_file(directory.path());
    let output = flash_replaying(
        "identity-only.transcript",
        &["--json", "--expect-partition-table", path_text(&table)],
    );
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert_eq!(
        document(&output)["errors"][0]["kind"],
        "invalid-expected-partition-table"
    );
}

#[test]
fn the_partition_table_offset_is_read_as_a_quantity() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let table = partition_table_file(directory.path());
    let run_with = |offset: &str| {
        flash_replaying_board(
            "esp32-s3-application.json",
            "identity-only.transcript",
            &[
                "--expect-partition-table",
                path_text(&table),
                "--partition-table-offset",
                offset,
            ],
        )
    };
    // 0x20000 is where the application goes: the offset reached the library.
    let output = run_with("128 KiB");
    assert_eq!(output.status.code(), Some(1));
    let stderr = text(&output.stderr);
    assert!(stderr.contains("\"image at 0x20000\" writes"), "{stderr}");
    let output = run_with("there");
    assert_eq!(output.status.code(), Some(1));
    let stderr = text(&output.stderr);
    assert!(stderr.contains("--partition-table-offset"), "{stderr}");
}

#[test]
fn a_missing_partition_table_file_exits_1() {
    let output = flash_replaying_board(
        "esp32-s3-application.json",
        "identity-only.transcript",
        &["--expect-partition-table", "no-such-file.bin"],
    );
    assert_eq!(output.status.code(), Some(1));
    let stderr = text(&output.stderr);
    assert!(stderr.contains("no-such-file.bin"), "{stderr}");
}

#[test]
fn verification_failure_exits_3() {
    let output = flash_replaying("flash-md5-mismatch.transcript", &["--json"]);
    assert_eq!(output.status.code(), Some(3), "{}", text(&output.stderr));
    let document = document(&output);
    assert_eq!(document["ok"], false);
    assert_eq!(document["errors"][0]["kind"], "verification-failed");
    assert_eq!(document["errors"][0]["class"], "verification");
}

#[test]
fn device_errors_exit_2() {
    let output = flash_replaying("flash-no-sync.transcript", &[]);
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("BOOT"));
}

#[test]
fn disconnect_exits_2() {
    let output = flash_replaying("flash-disconnect.transcript", &["--json"]);
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
    let document = document(&output);
    assert_eq!(document["errors"][0]["class"], "device");
    assert_eq!(
        document["errors"][0]["during"],
        "writing \"bootloader\" at 0x0"
    );
    let message = document["errors"][0]["message"].as_str().unwrap();
    assert!(
        message.contains("the device disconnected while writing \"bootloader\" at 0x0"),
        "{message}"
    );
    let output = flash_replaying("flash-disconnect.transcript", &["--progress", "quiet"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = text(&output.stderr);
    assert!(
        stderr.starts_with(
            "error: the device disconnected while writing \"bootloader\" at 0x0: check the cable"
        ),
        "{stderr}"
    );
}

/// `flash` with one recorded session for each board.
fn flash_several(transcripts: &[&str], extra: &[&str]) -> Output {
    let board = boards(USB_BOARD);
    let paths: Vec<PathBuf> = transcripts
        .iter()
        .map(|name| transcript_path(name))
        .collect();
    let mut arguments = vec!["flash", "--board", path_text(&board)];
    for path in &paths {
        arguments.extend(["--replay", path_text(path)]);
    }
    arguments.extend_from_slice(extra);
    run(&arguments)
}

#[test]
fn several_boards_give_one_result_each() {
    let output = flash_several(
        &[
            "flash-esp32s3-usb.transcript",
            "flash-md5-mismatch.transcript",
            "flash-disconnect.transcript",
        ],
        &["--json"],
    );
    // The highest exit code of the failures: a verification failure.
    assert_eq!(output.status.code(), Some(3), "{}", text(&output.stderr));
    let stderr = text(&output.stderr);
    assert!(stderr.contains(".transcript: done\n"), "{stderr}");
    assert!(
        stderr.contains("flash-md5-mismatch.transcript: error: "),
        "{stderr}"
    );
    let document = document(&output);
    assert_eq!(document["ok"], false);
    let boards = document["boards"].as_array().unwrap();
    assert_eq!(boards.len(), 3);
    assert_eq!(boards[0]["ok"], true);
    assert_eq!(boards[0]["report"]["verified"], true);
    assert!(
        boards[0]["port"]
            .as_str()
            .unwrap()
            .ends_with("flash-esp32s3-usb.transcript")
    );
    assert_eq!(boards[1]["errors"][0]["kind"], "verification-failed");
    assert_eq!(boards[2]["errors"][0]["class"], "device");
}

#[test]
fn several_boards_for_humans() {
    let output = flash_several(
        &["flash-esp32s3-usb.transcript", "flash-no-sync.transcript"],
        &[],
    );
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(
        stdout.contains("flash-esp32s3-usb.transcript: flashed esp32-s3-devkitc"),
        "{stdout}"
    );
    // Every line of the output names its board, the count excepted.
    for line in stdout
        .lines()
        .filter(|line| !line.ends_with("boards flashed"))
    {
        assert!(line.contains(".transcript: "), "{line}");
    }
    assert!(
        stdout.contains("flash-no-sync.transcript: failed\n"),
        "{stdout}"
    );
    assert!(
        stdout.contains("flash-esp32s3-usb.transcript: passed\n"),
        "{stdout}"
    );
    assert!(stdout.ends_with("1 of 2 boards flashed\n"), "{stdout}");
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("flash-no-sync.transcript: error: "),
        "{stderr}"
    );
    // Every line of progress names its board.
    for line in stderr.lines() {
        assert!(line.contains(".transcript: "), "{line}");
    }
}

#[test]
fn several_boards_that_pass_exit_0() {
    let output = flash_several(
        &[
            "flash-esp32s3-usb.transcript",
            "flash-esp32s3-usb.transcript",
        ],
        &["--progress", "json"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(text(&output.stdout).ends_with("2 of 2 boards flashed\n"));
    for line in text(&output.stderr).lines() {
        let event: Value = serde_json::from_str(line).unwrap();
        assert!(event["port"].is_string(), "{line}");
    }
}

#[test]
fn several_boards_refuse_what_is_for_one_board() {
    let manifest = boards(USB_BOARD);
    let output = run(&[
        "flash",
        "--board",
        path_text(&manifest),
        "--port",
        "/nowhere/a",
        "--port",
        "/nowhere/a",
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("given twice"));
    let output = run(&[
        "flash",
        "--board",
        path_text(&manifest),
        "--all-ports",
        "--port",
        "/nowhere/a",
    ]);
    assert_eq!(output.status.code(), Some(1));
    let output = run(&[
        "flash",
        "--board",
        path_text(&manifest),
        "--port",
        "/nowhere/a",
        "--port",
        "/nowhere/b",
    ]);
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
    assert!(text(&output.stdout).ends_with("0 of 2 boards flashed\n"));
}

#[test]
fn several_boards_of_different_chips_each_get_their_own() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let board = |identifier: &str, chip: &str, layout: PathBuf, rest: &str| {
        format!(
            "[[board]]\nidentifier = \"{identifier}\"\nprotocol = \"espressif\"\nchip = \"{chip}\"\n\
             layout = \"{}\"\n{rest}\n\
             [[board.image]]\npartition = \"bootloader\"\npath = \"{}\"\n\
             [[board.image]]\npartition = \"application\"\npath = \"{}\"\n",
            path_text(&layout),
            path_text(&images("bootloader.bin")),
            path_text(&images("application.bin")),
        )
    };
    // The S3 has a USB identity; the C3 is the board behind a serial bridge.
    let manifest = directory.path().join("two-chips.toml");
    let s3 = board(
        "s3",
        "esp32-s3",
        fixture(ESP32),
        "reset = \"espressif-usb-serial-jtag\"\napplication-devices = [{ vendor = 0x303a, product = 0x1001 }]",
    );
    let c3 = board(
        "c3",
        "esp32-c3",
        workspace.join("hardware/qemu/esp32c3-4mb.toml"),
        "reset = \"none\"",
    );
    fs::write(&manifest, s3 + &c3).unwrap();
    let first = transcript_path("flash-esp32s3-usb.transcript");
    let second = transcript_path("flash-esp32c3-qemu.transcript");
    let output = run(&[
        "flash",
        "--board",
        path_text(&manifest),
        "--replay",
        path_text(&first),
        "--replay",
        path_text(&second),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let document = document(&output);
    assert_eq!(document["boards"][0]["report"]["board"], "s3");
    assert_eq!(document["boards"][1]["report"]["board"], "c3");
}

fn manifest_with_image(directory: &Path, path: &str) -> PathBuf {
    let manifest = directory.join("manifest.toml");
    let layout = fixture(ESP32);
    fs::write(
        &manifest,
        format!(
            "[[board]]\nidentifier = \"b\"\nprotocol = \"espressif\"\nchip = \"esp32-s3\"\n\
             layout = \"{}\"\nreset = \"espressif-usb-serial-jtag\"\n\
             application-devices = [{{ vendor = 0x303a, product = 0x1001 }}]\n\n\
             [[board.image]]\npartition = \"application\"\npath = \"{path}\"\n",
            path_text(&layout)
        ),
    )
    .unwrap();
    manifest
}

#[test]
fn input_errors_exit_1_before_the_device() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let manifest = manifest_with_image(directory.path(), "missing.bin");
    let transcript = transcript_path("identity-only.transcript");
    let output = run(&[
        "flash",
        "--board",
        path_text(&manifest),
        "--replay",
        path_text(&transcript),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    let document = document(&output);
    assert_eq!(document["errors"][0]["class"], "input");
    assert!(
        document["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("missing.bin")
    );
}

#[test]
fn url_paths_are_refused_natively() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let manifest = manifest_with_image(directory.path(), "https://example.com/a.bin");
    let transcript = transcript_path("identity-only.transcript");
    let output = run(&[
        "flash",
        "--board",
        path_text(&manifest),
        "--replay",
        path_text(&transcript),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    let message = document(&output)["errors"][0]["message"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(message.contains("web package"), "{message}");
}

/// Whether the bytes the host wrote match the tokens of the transcript line, a `..` standing for
/// one or more bytes up to the next literal one.
fn host_matches(tokens: &[HostToken], bytes: &[u8]) -> bool {
    let mut position = 0;
    let mut index = 0;
    while let Some(token) = tokens.get(index) {
        match token {
            HostToken::Byte(byte) => {
                if bytes.get(position) != Some(byte) {
                    return false;
                }
                position += 1;
            }
            HostToken::Any => {
                let Some(HostToken::Byte(next)) = tokens.get(index + 1) else {
                    return false;
                };
                let Some(length) = bytes
                    .get(position + 1..)
                    .and_then(|rest| rest.iter().position(|byte| byte == next))
                else {
                    return false;
                };
                position += 1 + length;
            }
            HostToken::Count(count) => {
                if position + count > bytes.len() {
                    return false;
                }
                position += count;
            }
        }
        index += 1;
    }
    position == bytes.len()
}

#[test]
fn record_writes_the_transcript() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let recorded = directory.path().join("recorded.transcript");
    let output = flash_replaying(
        "flash-esp32s3-usb.transcript",
        &["--record", path_text(&recorded), "--json"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let original = Transcript::parse(
        &fs::read_to_string(transcript_path("flash-esp32s3-usb.transcript")).unwrap(),
    )
    .unwrap();
    let copy = Transcript::parse(&fs::read_to_string(&recorded).unwrap()).unwrap();
    assert_eq!(copy.identity, original.identity);
    assert_eq!(copy.events.len(), original.events.len());
    for (expected, actual) in original.events.iter().zip(&copy.events) {
        match (&expected.event, &actual.event) {
            (Event::Host(tokens), Event::Host(written)) => {
                let bytes: Vec<u8> = written
                    .iter()
                    .map(|token| match token {
                        HostToken::Byte(byte) => *byte,
                        HostToken::Any | HostToken::Count(_) => {
                            panic!("a recorded line has no wildcard")
                        }
                    })
                    .collect();
                assert!(host_matches(tokens, &bytes), "line {}", expected.line);
            }
            (event, other) => assert_eq!(event, other, "line {}", expected.line),
        }
    }
}

#[test]
fn record_writes_the_transcript_when_the_command_fails() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let recorded = directory.path().join("failed.transcript");
    let output = flash_replaying(
        "flash-md5-mismatch.transcript",
        &["--record", path_text(&recorded)],
    );
    assert_eq!(output.status.code(), Some(3));
    assert!(Transcript::parse(&fs::read_to_string(&recorded).unwrap()).is_ok());
}

fn detect_replaying(extra: &[&str]) -> Output {
    let transcript = transcript_path("detect-esp32s3-usb.transcript");
    let mut arguments = vec!["detect", "--replay", path_text(&transcript)];
    arguments.extend_from_slice(extra);
    run(&arguments)
}

#[test]
fn detect_prints_the_chip() {
    let output = detect_replaying(&[]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert_eq!(
        stdout,
        "protocol espressif\nchip esp32-s3\nflash 8 MiB\nusb 303a:1001\nsecure download mode no\n"
    );
    let output = detect_replaying(&["--json"]);
    let document = document(&output);
    assert_eq!(document["ok"], true);
    assert_eq!(document["chip"]["chip"], "esp32-s3");
}

#[test]
fn detect_needs_a_port() {
    let output = run(&["detect", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let message = document(&output)["errors"][0]["message"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(message.contains("--port"), "{message}");
}

#[test]
fn detect_without_identity_asks_for_a_protocol() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let transcript = directory.path().join("bridge.transcript");
    fs::write(&transcript, "! timeout\n").unwrap();
    let output = run(&["detect", "--replay", path_text(&transcript), "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let document = document(&output);
    assert_eq!(document["errors"][0]["kind"], "protocol-required");
    assert!(
        document["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("--protocol")
    );
    let output = run(&[
        "detect",
        "--replay",
        path_text(&transcript),
        "--protocol",
        "espressif",
    ]);
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
}

#[test]
fn image_build_writes_the_merged_image() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let board = boards(USB_BOARD);
    let merged = directory.path().join("out.bin");
    let output = run(&[
        "image",
        "build",
        "--board",
        path_text(&board),
        "--output",
        path_text(&merged),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let bytes = fs::read(&merged).unwrap();
    assert_eq!(
        text(&output.stdout),
        format!("wrote {} bytes to {}\n", bytes.len(), merged.display())
    );
    assert_eq!(bytes.len(), 0x20000 + 8192);
    assert_eq!(
        bytes[..4096],
        fs::read(images("bootloader.bin")).unwrap()[..]
    );
    assert_eq!(
        bytes[0x20000..],
        fs::read(images("application.bin")).unwrap()[..]
    );
    assert_eq!(bytes[0x8000..0x8004], [0xAA, 0x50, 0x01, 0x02]);

    let filled = directory.path().join("filled.bin");
    let output = run(&[
        "image",
        "build",
        "--board",
        path_text(&board),
        "--output",
        path_text(&filled),
        "--fill",
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let document = document(&output);
    assert_eq!(document["ok"], true);
    assert_eq!(document["bytes"], 8 * 1024 * 1024);
    assert_eq!(fs::metadata(&filled).unwrap().len(), 8 * 1024 * 1024);
}

#[test]
fn image_build_writes_a_uf2_file() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    fs::write(directory.path().join("application.bin"), [0x5A; 300]).unwrap();
    let board = directory.path().join("pico.toml");
    fs::write(
        &board,
        "[[board]]\nidentifier = \"pico\"\nprotocol = \"uf2\"\nchip = \"rp2040\"\n[[board.image]]\noffset = 0x1000\npath = \"application.bin\"\n",
    )
    .unwrap();
    let file = directory.path().join("out.uf2");
    let output = run(&[
        "image",
        "build",
        "--board",
        path_text(&board),
        "--format",
        "uf2",
        "--output",
        path_text(&file),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let bytes = fs::read(&file).unwrap();
    // The segment is padded with 0xFF to the erase unit of 4 KiB: 16 blocks.
    assert_eq!(bytes.len(), 16 * 512);
    assert_eq!(bytes[..4], *b"UF2\n");
    // The target address of the first block, and the family identifier.
    assert_eq!(bytes[12..16], 0x1000_1000u32.to_le_bytes());
    assert_eq!(bytes[28..32], 0xe48b_ff56u32.to_le_bytes());
    assert_eq!(bytes[32..36], [0x5A; 4]);

    let output = run(&[
        "image",
        "build",
        "--board",
        path_text(&board),
        "--format",
        "uf2",
        "--fill",
        "--output",
        path_text(&file),
    ]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("--fill"));
}

/// A directory that acts as a UF2 drive: it has `INFO_UF2.TXT`, and the bootloader (a thread)
/// takes `NANOFLASH.UF2` and leaves, as a drive does when the board restarts.
fn uf2_drive(parent: &Path, leaves: bool) -> (PathBuf, std::thread::JoinHandle<()>) {
    let drive = parent.join("RPI-RP2");
    fs::create_dir(&drive).unwrap();
    fs::write(
        drive.join("INFO_UF2.TXT"),
        "UF2 Bootloader v3.0\r\nModel: Raspberry Pi RP2\r\nBoard-ID: RPI-RP2\r\n",
    )
    .unwrap();
    let watched = drive.clone();
    let thread = std::thread::spawn(move || {
        if !leaves {
            return;
        }
        for _ in 0..200 {
            if watched.join("NANOFLASH.UF2").exists() {
                std::thread::sleep(Duration::from_millis(400));
                fs::remove_file(watched.join("INFO_UF2.TXT")).unwrap();
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    (drive, thread)
}

fn uf2_board(directory: &Path) -> PathBuf {
    fs::write(directory.join("application.bin"), [0x5A; 300]).unwrap();
    let board = directory.join("pico.toml");
    fs::write(
        &board,
        "[[board]]\nidentifier = \"pico\"\nprotocol = \"uf2\"\nchip = \"rp2040\"\nreset = \"uf2-touch-1200\"\n[[board.image]]\noffset = 0x1000\npath = \"application.bin\"\n",
    )
    .unwrap();
    board
}

#[test]
fn flash_copies_a_uf2_file_to_the_drive() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let board = uf2_board(directory.path());
    let (drive, bootloader) = uf2_drive(directory.path(), true);
    let output = run(&[
        "flash",
        "--board",
        path_text(&board),
        "--volume",
        path_text(&drive),
    ]);
    bootloader.join().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(stdout.contains("flashed pico (rp2040)"), "{stdout}");
    assert!(stdout.contains("accepted by the bootloader"), "{stdout}");
    assert!(text(&output.stderr).contains("nothing was read back"));
    let file = fs::read(drive.join("NANOFLASH.UF2")).unwrap();
    assert_eq!(file.len(), 16 * 512);
    assert_eq!(file[12..16], 0x1000_1000u32.to_le_bytes());
}

#[test]
fn flash_checks_the_images_before_it_touches_the_port() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let board = directory.path().join("pico.toml");
    fs::write(
        &board,
        "[[board]]\nidentifier = \"pico\"\nprotocol = \"uf2\"\nchip = \"rp2040\"\nreset = \"uf2-touch-1200\"\n[[board.image]]\noffset = 0x1000\npath = \"missing.bin\"\n",
    )
    .unwrap();
    let empty = directory.path().join("no-drive");
    fs::create_dir(&empty).unwrap();
    let output = run(&[
        "flash",
        "--board",
        path_text(&board),
        "--volume",
        path_text(&empty),
        "--port",
        "this-port-does-not-exist",
    ]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    let stderr = text(&output.stderr);
    assert!(stderr.contains("missing.bin"), "{stderr}");
    assert!(!stderr.contains("this-port-does-not-exist"), "{stderr}");
}

#[test]
fn read_and_run_refuse_a_uf2_board_with_a_clear_message() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let board = uf2_board(directory.path());
    let output_file = directory.path().join("flash.bin");
    let read = run(&[
        "read",
        "--board",
        path_text(&board),
        "--output",
        path_text(&output_file),
    ]);
    assert_eq!(read.status.code(), Some(1), "{}", text(&read.stderr));
    let stderr = text(&read.stderr);
    assert!(
        stderr.contains("`read`") && stderr.contains("use `nanoflash flash`"),
        "{stderr}"
    );
    assert!(!stderr.contains("not enabled"), "{stderr}");
    let image = directory.path().join("application.bin");
    let launched = run(&[
        "run",
        "--board",
        path_text(&board),
        "--no-monitor",
        path_text(&image),
    ]);
    assert_eq!(
        launched.status.code(),
        Some(1),
        "{}",
        text(&launched.stderr)
    );
    assert!(text(&launched.stderr).contains("`run`"));
}

#[test]
fn flash_reports_a_uf2_board_in_json() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let board = uf2_board(directory.path());
    let (drive, bootloader) = uf2_drive(directory.path(), true);
    let output = run(&[
        "flash",
        "--board",
        path_text(&board),
        "--volume",
        path_text(&drive),
        "--json",
    ]);
    bootloader.join().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let document = document(&output);
    assert_eq!(document["ok"], true);
    assert_eq!(document["report"]["verified"], false);
    assert_eq!(document["report"]["chip"]["protocol"], "uf2");
    assert_eq!(
        document["report"]["warnings"][0]["kind"],
        "not-verified-uf2"
    );
}

#[test]
fn flash_refuses_erase_all_on_a_uf2_board() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let board = uf2_board(directory.path());
    let (drive, bootloader) = uf2_drive(directory.path(), false);
    let output = run(&[
        "flash",
        "--board",
        path_text(&board),
        "--volume",
        path_text(&drive),
        "--erase-all",
    ]);
    bootloader.join().unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("no erase command"));
    assert!(!drive.join("NANOFLASH.UF2").exists());
}

#[test]
fn flash_refuses_an_expected_partition_table_on_a_uf2_board() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let board = uf2_board(directory.path());
    let drive = directory.path().join("drive");
    let table = partition_table_file(directory.path());
    let output = run(&[
        "flash",
        "--board",
        path_text(&board),
        "--volume",
        path_text(&drive),
        "--expect-partition-table",
        path_text(&table),
    ]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("--expect-partition-table"));
}

#[test]
fn layout_check_with_a_manifest() {
    let layout = fixture(ESP32);
    let board = boards(USB_BOARD);
    let output = run(&[
        "layout",
        "check",
        path_text(&layout),
        "--manifest",
        path_text(&board),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    let row = |name: &str| {
        stdout
            .lines()
            .find(|line| line.starts_with(name))
            .unwrap_or_else(|| panic!("no {name} row in {stdout}"))
            .to_string()
    };
    assert!(row("bootloader").contains("4 KiB"), "{stdout}");
    assert!(row("application").contains("8 KiB"), "{stdout}");
}

#[test]
fn layout_check_warns_on_a_different_table() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let table = directory.path().join("table.bin");
    fs::write(&table, vec![0u8; 0xC00]).unwrap();
    let manifest = directory.path().join("manifest.toml");
    let layout = fixture(ESP32);
    fs::write(
        &manifest,
        format!(
            "[[board]]\nidentifier = \"b\"\nprotocol = \"espressif\"\nchip = \"esp32-s3\"\n\
             layout = \"{}\"\n\n[[board.image]]\npartition = \"partition-table\"\npath = \"{}\"\n",
            path_text(&layout),
            path_text(&table)
        ),
    )
    .unwrap();
    let output = run(&[
        "layout",
        "check",
        path_text(&layout),
        "--manifest",
        path_text(&manifest),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("warning:"));
    let output = run(&[
        "layout",
        "check",
        path_text(&layout),
        "--manifest",
        path_text(&manifest),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stderr.is_empty());
    assert_eq!(
        document(&output)["warnings"][0]["kind"],
        "partition-table-differs"
    );
}

#[test]
fn image_and_manifest_conflict() {
    let layout = fixture(ESP32);
    let board = boards(USB_BOARD);
    let output = run(&[
        "layout",
        "check",
        path_text(&layout),
        "--image",
        "a=b",
        "--manifest",
        path_text(&board),
    ]);
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn layout_check_names_the_boards_when_none_uses_the_layout() {
    let layout = fixture("sd-card.toml");
    let board = boards(USB_BOARD);
    let output = run(&[
        "layout",
        "check",
        path_text(&layout),
        "--manifest",
        path_text(&board),
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("esp32-s3-devkitc"));
}

#[test]
fn a_replay_that_diverges_exits_2() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let transcript = directory.path().join("short.transcript");
    fs::write(&transcript, "! identity 303a:1001\n> 01\n").unwrap();
    let board = boards(USB_BOARD);
    let output = run(&[
        "flash",
        "--board",
        path_text(&board),
        "--replay",
        path_text(&transcript),
    ]);
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
}

#[test]
fn port_and_replay_conflict() {
    let transcript = transcript_path("identity-only.transcript");
    let output = run(&[
        "detect",
        "--port",
        "/dev/null",
        "--replay",
        path_text(&transcript),
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("cannot be used with"));
}

#[test]
fn image_build_refuses_offsets_beyond_four_gibibytes() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    fs::write(directory.path().join("small.bin"), [0u8; 16]).unwrap();
    for offset in ["1099511627776", "18446744073709486080"] {
        let manifest = directory.path().join("manifest.json");
        fs::write(
            &manifest,
            format!(
                r#"{{"builds":[{{"chipFamily":"ESP32","parts":[{{"path":"small.bin","offset":{offset}}}]}}]}}"#
            ),
        )
        .unwrap();
        let merged = directory.path().join("out.bin");
        let output = run(&[
            "image",
            "build",
            "--board",
            path_text(&manifest),
            "--output",
            path_text(&merged),
            "--json",
        ]);
        assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
        let document = document(&output);
        assert_eq!(document["errors"][0]["kind"], "outside-address-range");
        assert!(!merged.exists());
    }
}

#[test]
fn secure_download_mode_is_flashed_without_verification() {
    // The connection of connect-secure-download, then the writes of flash-esp32s3-usb without
    // its MD5 checks.
    let flash = fs::read_to_string(transcript_path("flash-esp32s3-usb.transcript")).unwrap();
    let writes: String = format!("> c0 00 10 {}", flash.split_once("> c0 00 10 ").unwrap().1)
        .lines()
        .filter(|line| !line.starts_with("> c0 00 13") && !line.starts_with("< c0 01 13"))
        .map(|line| format!("{line}\n"))
        .collect();
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let transcript = directory.path().join("secure.transcript");
    fs::write(
        &transcript,
        fs::read_to_string(transcript_path("connect-secure-download.transcript")).unwrap()
            + &writes,
    )
    .unwrap();
    let board = boards(USB_BOARD);
    let output = run(&[
        "flash",
        "--board",
        path_text(&board),
        "--replay",
        path_text(&transcript),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(
        stdout.ends_with("not verified (secure download mode)\n"),
        "{stdout}"
    );
    assert!(
        text(&output.stderr).contains("warning: the chip is in secure download mode"),
        "{}",
        text(&output.stderr)
    );
}

// SAM-BA: the Arduino Nano 33 BLE.

fn samba_transcript(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../nanoflash/tests/transcripts/samba")
        .join(name)
}

fn hardware(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../hardware/nano33ble")
        .join(name)
}

fn flash_nano_33_ble(manifest: &Path, transcript: &str) -> Output {
    let transcript = samba_transcript(transcript);
    run(&[
        "flash",
        "--board",
        path_text(manifest),
        "--replay",
        path_text(&transcript),
        "--json",
    ])
}

#[test]
fn flashes_a_nano_33_ble_from_a_transcript() {
    let board = boards("nano33ble.toml");
    let output = flash_nano_33_ble(&board, "flash-nano33ble.transcript");
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let document = document(&output);
    assert_eq!(document["ok"], true);
    assert_eq!(document["report"]["chip"]["chip"], "nrf52840");
    assert_eq!(document["report"]["chip"]["writable_from"], 65536);
    assert_eq!(document["report"]["verified"], true);
}

#[test]
fn the_samd21_erase_to_the_end_of_flash_is_a_warning() {
    let board = boards("mkr-wifi-1010.toml");
    let transcript = samba_transcript("flash-mkrwifi1010.transcript");
    let arguments = [
        "flash",
        "--board",
        path_text(&board),
        "--replay",
        path_text(&transcript),
    ];
    let message = "the bootloader erased the flash from 0x2000 to its end at 0x40000 before writing, so what was stored there besides the images is gone";
    let human = run(&arguments);
    assert_eq!(human.status.code(), Some(0), "{}", text(&human.stderr));
    assert!(
        text(&human.stderr).contains(&format!("warning: {message}\n")),
        "{}",
        text(&human.stderr)
    );
    let json = run(&[&arguments[..], &["--json"]].concat());
    assert_eq!(json.status.code(), Some(0), "{}", text(&json.stderr));
    let warning = &document(&json)["report"]["warnings"][0];
    assert_eq!(warning["kind"], "erases-to-end");
    assert_eq!(warning["from"], 0x2000);
    assert_eq!(warning["to"], 0x4_0000);
    assert_eq!(warning["partitions"], serde_json::json!([]));
    assert_eq!(warning["message"], message);
}

#[test]
fn samba_crc_mismatch_exits_3() {
    let board = boards("nano33ble.toml");
    let output = flash_nano_33_ble(&board, "flash-nano33ble-crc-mismatch.transcript");
    assert_eq!(output.status.code(), Some(3), "{}", text(&output.stderr));
    let document = document(&output);
    assert_eq!(document["errors"][0]["kind"], "verification-failed");
    assert_eq!(document["errors"][0]["checksum"], "CRC-16");
}

#[test]
fn samba_image_below_the_application_exits_1() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let manifest = directory.path().join("manifest.toml");
    let layout = hardware("layout.toml");
    let application = images("application.bin");
    let bootloader = images("bootloader.bin");
    fs::write(
        &manifest,
        format!(
            "[[board]]\nidentifier = \"arduino-nano-33-ble\"\nprotocol = \"samba\"\n\
             chip = \"nrf52840\"\nlayout = \"{}\"\nreset = \"touch-1200\"\n\
             application-devices = [{{ vendor = 0x2341, product = 0x805a }}]\n\
             bootloader-devices = [{{ vendor = 0x2341, product = 0x005a }}]\n\n\
             [[board.image]]\npartition = \"bootloader\"\npath = \"{}\"\n\n\
             [[board.image]]\npartition = \"application\"\npath = \"{}\"\n",
            path_text(&layout),
            path_text(&bootloader),
            path_text(&application)
        ),
    )
    .unwrap();
    let output = flash_nano_33_ble(&manifest, "flash-below-application.transcript");
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    let document = document(&output);
    assert_eq!(document["errors"][0]["class"], "input");
    assert!(
        document["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("0x10000"),
        "{document}"
    );
}

#[test]
fn detects_a_nano_33_ble() {
    let transcript = samba_transcript("detect-nano33ble.transcript");
    for extra in [&[][..], &["--protocol", "samba"][..]] {
        let mut arguments = vec!["detect", "--replay", path_text(&transcript)];
        arguments.extend_from_slice(extra);
        let output = run(&arguments);
        assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
        let stdout = text(&output.stdout);
        for line in [
            "protocol samba",
            "chip nrf52840",
            "flash 1 MiB",
            "writable from 0x10000",
        ] {
            assert!(
                stdout.lines().any(|found| found == line),
                "{line} in {stdout}"
            );
        }
    }
}

#[test]
fn the_nano_33_ble_layout_matches_nanoglia() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let layout = hardware("layout.toml");
    let write = |format: &str, name: &str| {
        let path = directory.path().join(name);
        let output = run(&[
            "layout",
            "write",
            path_text(&layout),
            "--format",
            format,
            "--output",
            path_text(&path),
        ]);
        assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
        fs::read_to_string(path).unwrap()
    };
    // nanoglia's hardware/nano33ble/memory.x: FLASH ORIGIN 0x00010000, LENGTH 1024K - 64K.
    assert_eq!(
        write("linker", "memory.x"),
        "/* Generated by nanoflash from the board layout. Do not edit. */\nMEMORY\n{\n  \
         BOOTLOADER : ORIGIN = 0x00000000, LENGTH = 0x00010000\n  \
         FLASH : ORIGIN = 0x00010000, LENGTH = 0x000F0000\n}\n"
    );
    let constants = write("constants", "constants.rs");
    assert!(constants.contains("0x0001_0000"), "{constants}");
    assert!(constants.contains("0x000F_0000"), "{constants}");
}

#[test]
fn the_hardware_manifest_parses() {
    let manifest = hardware("manifest.toml");
    let parsed =
        nanoflash::manifest::Manifest::parse(&fs::read_to_string(&manifest).unwrap()).unwrap();
    assert_eq!(parsed.boards.len(), 1);
    assert_eq!(
        parsed.boards[0].protocol,
        nanoflash::manifest::Protocol::Samba
    );
    assert_eq!(parsed.boards[0].chip, "nrf52840");
    let layout = hardware("layout.toml");
    let output = run(&["layout", "check", path_text(&layout)]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
}

// arduino/BOSSA's emulated SAM-BA bootloader, recorded by hardware/samba-emulator/run.sh.

#[test]
fn replays_the_emulator_recording() {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let board = repository.join("hardware/samba-emulator/nano33ble.toml");
    let transcript = samba_transcript("recorded/emulator-nano33ble.transcript");
    let output = run(&[
        "flash",
        "--board",
        path_text(&board),
        "--replay",
        path_text(&transcript),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let document = document(&output);
    assert_eq!(document["ok"], true);
    assert_eq!(document["report"]["verified"], true);
}

#[test]
fn layout_check_counts_hex_images_decoded() {
    let layout = fixture("uno.toml");
    let hex = images("avr-application.hex");
    let argument = format!("application={}", path_text(&hex));
    let output = run(&[
        "layout",
        "check",
        path_text(&layout),
        "--image",
        &argument,
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    let entry = document["report"]["partitions"]
        .as_array()
        .or_else(|| document["partitions"].as_array())
        .and_then(|partitions| {
            partitions
                .iter()
                .find(|entry| entry["name"] == "application")
        })
        .unwrap_or_else(|| panic!("{document}"));
    assert_eq!(entry["image_size"], 300, "{entry}");
}

/// The size `layout check` reports for the image of `partition`.
fn checked_image_size(layout: &str, partition: &str, image: &Path) -> Value {
    let layout = fixture(layout);
    let argument = format!("{partition}={}", path_text(image));
    let output = run(&[
        "layout",
        "check",
        path_text(&layout),
        "--image",
        &argument,
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    let entry = document["report"]["partitions"]
        .as_array()
        .or_else(|| document["partitions"].as_array())
        .and_then(|partitions| partitions.iter().find(|entry| entry["name"] == partition))
        .unwrap_or_else(|| panic!("{document}"));
    entry["image_size"].clone()
}

#[test]
fn check_reads_elf_images() {
    let elf = images("application.elf");
    assert_eq!(
        checked_image_size("nrf52840-arduino.toml", "application", &elf),
        8192
    );
    // An AVR file has data spaces above the flash, which are not part of the image.
    let avr = images("avr-application.elf");
    assert_eq!(checked_image_size("uno.toml", "application", &avr), 300);
}

#[test]
fn check_warns_about_the_segments_of_an_avr_elf_that_are_not_written() {
    let layout = fixture("uno.toml");
    let avr = images("avr-application.elf");
    let argument = format!("application={}", path_text(&avr));
    let output = run(&[
        "layout",
        "check",
        path_text(&layout),
        "--image",
        &argument,
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let document = document(&output);
    let warning = &document["warnings"][0];
    assert_eq!(warning["kind"], "elf-segments-not-written", "{document}");
    assert!(
        warning["message"]
            .as_str()
            .unwrap()
            .contains(".eeprom at 0x810000..0x810004"),
        "{document}"
    );
    let output = run(&["layout", "check", path_text(&layout), "--image", &argument]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(
        text(&output.stderr).contains("warning: the ELF image")
            && text(&output.stderr).contains(".eeprom at 0x810000..0x810004"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn check_refuses_an_elf_image_that_starts_elsewhere() {
    // application.elf starts at 0x10000; the bootloader partition of the Nano 33 BLE is below.
    let layout = fixture("nrf52840-arduino.toml");
    let elf = images("application.elf");
    let argument = format!("bootloader={}", path_text(&elf));
    let output = run(&[
        "layout",
        "check",
        path_text(&layout),
        "--image",
        &argument,
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    let document = document(&output);
    assert_eq!(document["errors"][0]["kind"], "misplaced-elf", "{document}");
    assert!(
        document["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("starts at 0x10000"),
        "{document}"
    );
}

#[test]
fn check_refuses_a_file_named_elf_that_is_not_one() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let file = directory.path().join("firmware.elf");
    fs::write(&file, [0u8; 64]).unwrap();
    let layout = fixture("uno.toml");
    let argument = format!("application={}", path_text(&file));
    let output = run(&["layout", "check", path_text(&layout), "--image", &argument]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        text(&output.stderr).contains("it is not an ELF file"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn check_refuses_a_binary_image_larger_than_its_partition() {
    // 1 MiB is larger than the application partition of the Uno.
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let file = directory.path().join("large.bin");
    fs::File::create(&file).unwrap().set_len(1 << 20).unwrap();
    let layout = fixture("uno.toml");
    let argument = format!("application={}", path_text(&file));
    let output = run(&["layout", "check", path_text(&layout), "--image", &argument]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert!(
        text(&output.stderr).contains("application"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn layout_check_names_the_line_of_a_bad_hex_image() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let hex = directory.path().join("broken.hex");
    fs::write(&hex, ":0100000055AB\n:00000001FF\n").unwrap();
    let layout = fixture("uno.toml");
    let argument = format!("application={}", path_text(&hex));
    let output = run(&["layout", "check", path_text(&layout), "--image", &argument]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        text(&output.stderr).contains("is invalid at line 1"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn layout_check_refuses_a_hex_image_that_starts_elsewhere() {
    // The fixture starts at 0x0; the bootloader partition of the Uno starts at 0x7e00.
    let layout = fixture("uno.toml");
    let hex = images("avr-application.hex");
    let argument = format!("bootloader={}", path_text(&hex));
    let output = run(&[
        "layout",
        "check",
        path_text(&layout),
        "--image",
        &argument,
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    let document = document(&output);
    assert_eq!(
        document["errors"][0]["kind"], "misplaced-intel-hex",
        "{document}"
    );
    let message = document["errors"][0]["message"].as_str().unwrap();
    assert!(
        message.contains("starts at 0x0")
            && message.contains("the partition \"bootloader\" it is written to starts at 0x7e00"),
        "{message}"
    );
}

// AVR: Arduino Uno, Nano, Mega 2560 and Leonardo.

fn avr_transcript(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../nanoflash/tests/transcripts/avr")
        .join(name)
}

fn flash_uno(transcript: &str) -> Output {
    let board = boards("uno.toml");
    let transcript = avr_transcript(transcript);
    run(&[
        "flash",
        "--board",
        path_text(&board),
        "--replay",
        path_text(&transcript),
        "--json",
    ])
}

#[test]
fn flashes_an_uno_from_a_transcript() {
    let output = flash_uno("flash-uno.transcript");
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let document = document(&output);
    assert_eq!(document["ok"], true);
    assert_eq!(document["report"]["chip"]["writable_to"], 32256);
    assert_eq!(document["report"]["verified"], true);
}

#[test]
fn avr_read_back_difference_exits_3() {
    let output = flash_uno("flash-uno-read-back.transcript");
    assert_eq!(output.status.code(), Some(3), "{}", text(&output.stderr));
    let document = document(&output);
    assert_eq!(document["errors"][0]["kind"], "read-back-differs");
    assert_eq!(document["errors"][0]["offset"], 133);
}

#[test]
fn avr_image_over_the_bootloader_exits_1() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let image = directory.path().join("sketch.bin");
    fs::write(&image, vec![0x55; 0x7E80]).unwrap();
    let manifest = directory.path().join("manifest.toml");
    fs::write(
        &manifest,
        format!(
            "[[board]]\nidentifier = \"arduino-uno-r3\"\nprotocol = \"stk500v1\"\n\
             chip = \"atmega328p\"\n\n[[board.image]]\noffset = 0\npath = \"{}\"\n",
            path_text(&image)
        ),
    )
    .unwrap();
    // The Uno's connection, then the end of the session: nothing is written.
    let connect = fs::read_to_string(avr_transcript("flash-uno.transcript")).unwrap();
    let signature = connect.find("< 14 1e 95 0f 10").unwrap() + "< 14 1e 95 0f 10\n".len();
    let transcript = directory.path().join("over-the-bootloader.transcript");
    fs::write(
        &transcript,
        format!("{}> 51 20\n< 14 10\n", &connect[..signature]),
    )
    .unwrap();
    let output = run(&[
        "flash",
        "--board",
        path_text(&manifest),
        "--replay",
        path_text(&transcript),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    let document = document(&output);
    assert_eq!(document["errors"][0]["class"], "input");
    assert!(
        document["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("0x7e00"),
        "{document}"
    );
}

#[test]
fn detects_an_uno_and_a_leonardo() {
    let uno = avr_transcript("detect-uno.transcript");
    let output = run(&["detect", "--replay", path_text(&uno)]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    for line in ["protocol stk500v1", "chip atmega328p", "writable to 0x7e00"] {
        assert!(
            stdout.lines().any(|found| found == line),
            "{line} in {stdout}"
        );
    }
    // The protocols also go by their names in Arduino's boards.txt, as in manifests: `arduino`
    // for the Uno, `wiring` for the Mega 2560 (its connection, then CMD_LEAVE_PROGMODE_ISP).
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let mega = directory.path().join("detect-mega2560.transcript");
    let connect = fs::read_to_string(avr_transcript("connect-mega2560.transcript")).unwrap();
    fs::write(
        &mega,
        connect + "> 1b 05 00 03 0e 11 01 01 02\n< 1b 05 00 02 0e 11 00 03\n",
    )
    .unwrap();
    for (alias, transcript, protocol) in
        [("arduino", &uno, "stk500v1"), ("wiring", &mega, "stk500v2")]
    {
        let output = run(&[
            "detect",
            "--replay",
            path_text(transcript),
            "--protocol",
            alias,
        ]);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{alias}: {}",
            text(&output.stderr)
        );
        let stdout = text(&output.stdout);
        assert!(
            stdout
                .lines()
                .any(|line| line == format!("protocol {protocol}")),
            "{alias}: {stdout}"
        );
    }
    let leonardo = avr_transcript("detect-leonardo.transcript");
    let output = run(&[
        "detect",
        "--replay",
        path_text(&leonardo),
        "--protocol",
        "avr109",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(stdout.contains("protocol avr109"), "{stdout}");
    assert!(stdout.contains("chip atmega32u4"), "{stdout}");
}

#[test]
fn the_avr_board_files_check() {
    use nanoflash::manifest::{Manifest, Protocol};
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../hardware");
    let boards = [
        ("uno", Protocol::Stk500v1, "atmega328p", 0x7E00),
        ("nano", Protocol::Stk500v1, "atmega328p", 0x7800),
        ("mega2560", Protocol::Stk500v2, "atmega2560", 0x3_C000),
        ("leonardo", Protocol::Avr109, "atmega32u4", 0x7000),
    ];
    for (name, protocol, chip, application) in boards {
        let layout = root.join(name).join("layout.toml");
        let output = run(&["layout", "check", path_text(&layout)]);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{name}: {}",
            text(&output.stderr)
        );
        let manifest = fs::read_to_string(root.join(name).join("manifest.toml")).unwrap();
        let parsed = Manifest::parse(&manifest).unwrap();
        assert_eq!(parsed.boards.len(), 1, "{name}");
        assert_eq!(parsed.boards[0].protocol, protocol, "{name}");
        assert_eq!(parsed.boards[0].chip, chip, "{name}");
        // The JSON twin, for the browser, lists the same board.
        let json = fs::read_to_string(root.join(name).join("manifest.json")).unwrap();
        assert_eq!(Manifest::parse(&json).unwrap(), parsed, "{name}");
        let layout = nanoflash::layout::Layout::from_toml(&fs::read_to_string(&layout).unwrap())
            .unwrap()
            .resolve()
            .unwrap();
        let size = layout
            .partitions
            .iter()
            .find(|partition| partition.definition.name == "application")
            .map(|partition| partition.size);
        assert_eq!(size, Some(application), "{name}");
    }
}

#[test]
fn the_library_layout_fixtures_are_the_board_files() {
    // The library's tests cannot read hardware/, which is not part of its package: they use these
    // copies.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../hardware");
    for name in ["uno", "nano"] {
        let board = fs::read_to_string(root.join(name).join("layout.toml")).unwrap();
        let copy = fs::read_to_string(fixture(&format!("{name}.toml"))).unwrap();
        assert_eq!(copy, board, "{name}");
    }
}

// The Arduino STK500 bootloaders emulated by simavr, recorded by hardware/simavr/run.sh.

#[test]
fn replays_the_simavr_recordings() {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let recordings = [
        ("uno.toml", "simavr-optiboot.transcript", None),
        ("nano.toml", "simavr-atmegaboot.transcript", Some("57600")),
        ("mega2560.toml", "simavr-mega2560.transcript", None),
    ];
    for (board, transcript, baud_rate) in recordings {
        let board = repository.join("hardware/simavr").join(board);
        let transcript = avr_transcript("recorded").join(transcript);
        let mut arguments = vec![
            "flash",
            "--board",
            path_text(&board),
            "--replay",
            path_text(&transcript),
            "--json",
        ];
        if let Some(rate) = baud_rate {
            arguments.extend_from_slice(&["--baud-rate", rate]);
        }
        let output = run(&arguments);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{}: {}",
            transcript.display(),
            text(&output.stderr)
        );
        let document = document(&output);
        assert_eq!(document["ok"], true, "{}", transcript.display());
        assert_eq!(
            document["report"]["verified"],
            true,
            "{}",
            transcript.display()
        );
    }
}

const DETECT: &str = "esp32-s3-detect.toml";

fn scratch() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

#[test]
fn check_previews_a_flash_size() {
    let layout = fixture(DETECT);
    let output = run(&[
        "layout",
        "check",
        path_text(&layout),
        "--flash-size",
        "8 MiB",
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let document = document(&output);
    let report = &document["report"];
    assert_eq!(report["flash_size"], 0x800000);
    assert_eq!(report["minimum_flash_size"], 0x400000);
    let storage = report["partitions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "storage")
        .unwrap();
    assert_eq!(storage["size"], 0x4e0000);
    assert_eq!(storage["minimum_size"], 0);
    assert_eq!(storage["growth"], 0x4e0000);
    assert_eq!(storage["grows_with_flash"], true);

    let output = run(&[
        "layout",
        "check",
        path_text(&layout),
        "--flash-size",
        "8 MiB",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    let first = stdout.lines().next().unwrap();
    assert!(first.contains("minimum 4 MiB (0x400000)"), "{stdout}");
    let header = stdout.lines().nth(1).unwrap();
    assert!(
        header.contains("minimum") && header.contains("growth"),
        "{stdout}"
    );
}

#[test]
fn check_of_a_fixed_layout_keeps_its_columns() {
    let layout = fixture(ESP32);
    let output = run(&["layout", "check", path_text(&layout)]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    let header = stdout.lines().nth(1).unwrap();
    let columns: Vec<&str> = header.split_whitespace().collect();
    assert_eq!(
        columns,
        ["name", "role", "offset", "end", "size", "image", "headroom"]
    );
    assert!(!stdout.contains("moves with the flash size"), "{stdout}");
}

#[test]
fn check_lists_moving_partitions() {
    let layout = fixture("growing.toml");
    let output = run(&["layout", "check", path_text(&layout)]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(
        stdout.ends_with("moves with the flash size: \"log\"\n"),
        "{stdout}"
    );
}

#[test]
fn check_with_a_flash_size_checks_images_at_the_minimum() {
    let directory = scratch();
    let layout = fixture(DETECT);
    let image = directory.path().join("storage.bin");
    // Fits the storage partition on 8 MiB (0x4e0000 bytes), not on the minimum flash.
    fs::write(&image, vec![0u8; 0x200000]).unwrap();
    let argument = format!("storage={}", image.display());
    for flash_size in [None, Some("8 MiB")] {
        let mut arguments = vec!["layout", "check", path_text(&layout), "--image", &argument];
        if let Some(size) = flash_size {
            arguments.extend(["--flash-size", size]);
        }
        let output = run(&arguments);
        assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    }
}

#[test]
fn write_for_a_flash_size_equals_the_fixed_table() {
    let directory = scratch();
    let grown = directory.path().join("grown.bin");
    let fixed = directory.path().join("fixed.bin");
    let detect = fixture(DETECT);
    let output = run(&[
        "layout",
        "write",
        path_text(&detect),
        "--format",
        "espressif",
        "--flash-size",
        "8 MiB",
        "--output",
        path_text(&grown),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let eight = fixture(ESP32);
    let output = run(&[
        "layout",
        "write",
        path_text(&eight),
        "--format",
        "espressif",
        "--output",
        path_text(&fixed),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(fs::read(&grown).unwrap(), fs::read(&fixed).unwrap());
}

#[test]
fn flash_size_errors_exit_1() {
    let directory = scratch();
    let out = directory.path().join("out.rs");
    let detect = fixture(DETECT);
    let fixed = fixture(ESP32);
    let cases: [(&[&str], &[&str]); 4] = [
        (
            &[
                "layout",
                "check",
                path_text(&fixed),
                "--flash-size",
                "8 MiB",
            ],
            &["fixed flash size of 0x800000"],
        ),
        (
            &[
                "layout",
                "check",
                path_text(&detect),
                "--flash-size",
                "2MiB",
            ],
            &["0x200000", "0x400000"],
        ),
        (
            &["layout", "check", path_text(&detect), "--flash-size", "8MB"],
            &["bad --flash-size", "8 MiB"],
        ),
        (
            &[
                "layout",
                "write",
                path_text(&detect),
                "--format",
                "constants",
                "--flash-size",
                "8 MiB",
                "--output",
                path_text(&out),
            ],
            &["minimum flash"],
        ),
    ];
    for (arguments, expected) in cases {
        let output = run(arguments);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}");
        let stderr = text(&output.stderr);
        for needle in expected {
            assert!(stderr.contains(needle), "{arguments:?}: {stderr}");
        }
        let mut with_json = arguments.to_vec();
        with_json.push("--json");
        let output = run(&with_json);
        assert_eq!(output.status.code(), Some(1), "{with_json:?}");
        assert_eq!(document(&output)["ok"], false, "{with_json:?}");
    }
}

#[test]
fn flash_warns_when_partitions_grew() {
    let output = flash_replaying_board("esp32-s3-detect.json", "flash-esp32s3-usb.transcript", &[]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("warning: the chip has 0x800000 bytes of flash"),
        "{stderr}"
    );
    assert!(
        stderr.contains("\"storage\" from 0xe0000 to 0x4e0000 bytes"),
        "{stderr}"
    );
    let output = flash_replaying_board(
        "esp32-s3-detect.json",
        "flash-esp32s3-usb.transcript",
        &["--json"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        document(&output)["report"]["warnings"][0]["kind"],
        "partitions-grew"
    );
}

#[test]
fn image_build_for_a_flash_size() {
    let directory = scratch();
    let board = boards("esp32-s3-detect.json");
    let minimum = directory.path().join("minimum.bin");
    let output = run(&[
        "image",
        "build",
        "--board",
        path_text(&board),
        "--output",
        path_text(&minimum),
        "--fill",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(fs::metadata(&minimum).unwrap().len(), 0x400000);

    let grown = directory.path().join("grown.bin");
    let output = run(&[
        "image",
        "build",
        "--board",
        path_text(&board),
        "--output",
        path_text(&grown),
        "--fill",
        "--flash-size",
        "8 MiB",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(fs::metadata(&grown).unwrap().len(), 0x800000);

    let output = run(&[
        "image",
        "build",
        "--board",
        path_text(&board),
        "--output",
        path_text(&grown),
        "--flash-size",
        "2 MiB",
    ]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
}

#[test]
fn image_build_converts_an_espressif_elf() {
    let directory = scratch();
    let elf_image = directory.path().join("elf.bin");
    let output = Command::new(env!("CARGO_BIN_EXE_nanoflash"))
        .env("TMPDIR", directory.path())
        .args([
            "image",
            "build",
            "--board",
            path_text(&boards("esp32-s3-elf.json")),
            "--output",
            path_text(&elf_image),
        ])
        .output()
        .expect("the nanoflash binary runs");
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let bytes = fs::read(&elf_image).unwrap();
    assert_eq!(bytes[0x20000], 0xE9);

    let reference = directory.path().join("reference.bin");
    let output = run(&[
        "image",
        "build",
        "--board",
        path_text(&boards(USB_BOARD)),
        "--output",
        path_text(&reference),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let reference = fs::read(&reference).unwrap();
    assert_eq!(bytes[0x8000..0x9000], reference[0x8000..0x9000]);
    // The command leaves no temporary file behind.
    let leftovers: Vec<_> = fs::read_dir(directory.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| name.to_string_lossy().starts_with("nanoflash-partitions"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

// The serial monitor.

fn monitor_transcript(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/transcripts")
        .join(name)
}

/// Runs `nanoflash monitor --replay <transcript> <extra>` with `stdin` as standard input.
fn monitor_replaying(transcript: &Path, stdin: &[u8], extra: &[&str]) -> Output {
    use std::io::Write;
    let directory = scratch();
    let mut child = Command::new(env!("CARGO_BIN_EXE_nanoflash"))
        .env("TMPDIR", directory.path())
        .env_remove("CARGO_MANIFEST_DIR")
        .env_remove("CARGO_MANIFEST_PATH")
        .args(["monitor", "--replay", path_text(transcript)])
        .args(extra)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("the nanoflash binary runs");
    let mut input = child.stdin.take().unwrap();
    // The command may end before it reads everything.
    let _ = input.write_all(stdin);
    drop(input);
    child.wait_with_output().unwrap()
}

fn nano_33_ble() -> PathBuf {
    boards("nano33ble.toml")
}

#[test]
fn monitor_passes_output_through() {
    let board = nano_33_ble();
    let transcript = monitor_transcript("monitor-nano33ble.transcript");
    let output = monitor_replaying(&transcript, b"ping\n", &["--board", path_text(&board)]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "boot\r\npong\r\nagain\r\n");
    let stderr = text(&output.stderr);
    assert!(stderr.contains("waiting up to 30 s"), "{stderr}");
    assert!(
        stderr.contains("monitoring ") && stderr.contains(" at 115200 baud; Ctrl-C quits"),
        "{stderr}"
    );
}

#[test]
fn monitor_json_lines() {
    let board = nano_33_ble();
    let transcript = monitor_transcript("monitor-nano33ble.transcript");
    let output = monitor_replaying(
        &transcript,
        b"ping\n",
        &["--board", path_text(&board), "--json"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let mut lines = Vec::new();
    let mut events = Vec::new();
    for line in text(&output.stdout).lines() {
        let value: Value = serde_json::from_str(line).unwrap();
        assert!(
            value["timestamp"].as_str().unwrap().ends_with('Z'),
            "{line}"
        );
        if let Some(event) = value["event"].as_str() {
            events.push(event.to_string());
        }
        if let Some(text) = value["line"].as_str() {
            lines.push(text.to_string());
        }
    }
    assert_eq!(lines, ["boot", "pong", "again"]);
    assert_eq!(events, ["connected", "disconnected", "connected"]);
}

/// The transcript of a device that prints a line, a defmt frame (`temperature 21`, framed as
/// esp-println does) and a line.
fn defmt_transcript() -> PathBuf {
    monitor_transcript("monitor-defmt.transcript")
}

#[test]
fn monitor_decodes_defmt() {
    let elf = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/images/defmt.elf");
    let output = monitor_replaying(
        &defmt_transcript(),
        b"",
        &["--elf", path_text(&elf), "--json"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let values: Vec<Value> = text(&output.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let frame = values
        .iter()
        .find_map(|value| value.get("defmt"))
        .expect("a defmt record");
    assert_eq!(frame["message"], "temperature 21");
    assert_eq!(frame["level"], "info");
    assert!(frame["location"].is_null(), "{frame}");
    let lines: Vec<&str> = values
        .iter()
        .filter_map(|value| value["line"].as_str())
        .collect();
    assert_eq!(lines, ["boot", "after"]);
}

#[test]
fn monitor_prints_defmt_frames_on_their_own_line() {
    let elf = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/images/defmt.elf");
    let output = monitor_replaying(&defmt_transcript(), b"", &["--elf", path_text(&elf)]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "boot\r\n[INFO ] temperature 21\nafter\r\n"
    );
}

#[test]
fn monitor_without_elf_shows_the_frame_bytes_as_text() {
    let output = monitor_replaying(&defmt_transcript(), b"", &["--json"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(!text(&output.stdout).contains("\"defmt\""));
}

#[test]
fn monitor_refuses_an_elf_file_without_a_defmt_table() {
    let elf = images("application.elf");
    let output = monitor_replaying(
        &defmt_transcript(),
        b"",
        &["--elf", path_text(&elf), "--json"],
    );
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    let failure: Value =
        serde_json::from_str(text(&output.stdout).lines().last().unwrap()).unwrap();
    let message = failure.to_string();
    assert!(message.contains("has no defmt table"), "{message}");
}

#[test]
fn monitor_refuses_a_missing_elf_file() {
    let output = monitor_replaying(&defmt_transcript(), b"", &["--elf", "does-not-exist.elf"]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert!(
        text(&output.stderr).contains("cannot read does-not-exist.elf"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn monitor_resets_first() {
    let board = nano_33_ble();
    let transcript = monitor_transcript("monitor-reset-nano33ble.transcript");
    let output = monitor_replaying(
        &transcript,
        b"",
        &[
            "--board",
            path_text(&board),
            "--reset",
            "--progress",
            "quiet",
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "started\r\n");
}

#[test]
fn monitor_reset_keeps_the_port_of_an_espressif_board() {
    // The session of `detect` (the same connection and reset), then the monitor on the same port:
    // a `! reopen` would be a second open, which misses the first lines of the start.
    let directory = scratch();
    let transcript = directory.path().join("monitor-reset-esp32s3.transcript");
    let mut session = fs::read_to_string(transcript_path("detect-esp32s3-usb.transcript")).unwrap();
    session.push_str("\n! signals dtr=0 rts=0\n< \"ESP-ROM:esp32s3\\r\\n\"\n");
    fs::write(&transcript, session).unwrap();
    let output = monitor_replaying(&transcript, b"", &["--reset", "--progress", "quiet"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "ESP-ROM:esp32s3\r\n");
}

/// Runs `monitor --reset --baud-rate 9600` over the reset of `detect` on an ESP32-S3, then
/// `after`.
fn monitor_reset_at_9600_baud(after: &str) -> Output {
    let directory = scratch();
    let transcript = directory.path().join("monitor-reset-baud.transcript");
    let mut session = fs::read_to_string(transcript_path("detect-esp32s3-usb.transcript")).unwrap();
    session.push_str(after);
    fs::write(&transcript, session).unwrap();
    monitor_replaying(
        &transcript,
        b"",
        &["--reset", "--baud-rate", "9600", "--progress", "quiet"],
    )
}

#[test]
fn monitor_reset_sets_the_baud_rate_of_the_port_it_keeps() {
    let output =
        monitor_reset_at_9600_baud("\n! baud 9600\n! signals dtr=0 rts=0\n< \"started\\r\\n\"\n");
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "started\r\n");
}

#[test]
fn monitor_reset_waits_for_a_device_that_leaves_before_the_baud_rate_change() {
    let output = monitor_reset_at_9600_baud(
        "\n! disconnect\n! reopen 303a:1001\n! signals dtr=0 rts=0\n< \"started\\r\\n\"\n",
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "started\r\n");
}

#[test]
fn monitor_reset_fails_when_the_baud_rate_cannot_be_set() {
    // The port expects the signals, so the change of the baud rate is an error.
    let output = monitor_reset_at_9600_baud("\n! signals dtr=0 rts=0\n");
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
    assert!(
        text(&output.stderr).contains("got ! baud 9600"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn monitor_without_a_device_identity_names_the_replay() {
    let directory = scratch();
    let transcript = directory.path().join("no-identity.transcript");
    fs::write(&transcript, "! signals dtr=0 rts=0\n< \"hi\\r\\n\"\n").unwrap();
    let output = monitor_replaying(&transcript, b"", &[]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "hi\r\n");
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("monitoring replay at 115200 baud"),
        "{stderr}"
    );
    assert!(!stderr.contains("any device"), "{stderr}");
}

#[test]
fn monitor_resets_one_of_several_boards_with_the_touch() {
    // Two boards and no --board-identifier: the board is not chosen, so the backend gets no
    // reset sequence. The SAM-BA backend then touches the port at 1200 baud, and the
    // transcript (which expects the touch) checks it.
    let boards = boards("samba-pair.toml");
    let transcript = monitor_transcript("monitor-reset-nano33ble.transcript");
    let output = monitor_replaying(
        &transcript,
        b"",
        &[
            "--board",
            path_text(&boards),
            "--reset",
            "--progress",
            "quiet",
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "started\r\n");
}

#[test]
fn monitor_errors_are_json_lines() {
    let directory = scratch();
    let transcript = directory.path().join("expects-input.transcript");
    fs::write(
        &transcript,
        "! identity 2341:805a\n! signals dtr=1 rts=0\n< \"hi\\r\\n\"\n> \"x\"\n",
    )
    .unwrap();
    let board = nano_33_ble();
    let output = monitor_replaying(&transcript, b"", &["--board", path_text(&board), "--json"]);
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
    assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    let last = stdout.lines().last().unwrap();
    let value: Value = serde_json::from_str(last).unwrap();
    assert_eq!(value["event"], "error", "{last}");
    assert!(value["errors"].as_array().is_some_and(|e| !e.is_empty()));
    assert!(stdout.ends_with('\n'));
}

#[test]
fn monitor_argument_errors_are_json_lines() {
    let output = Command::new(env!("CARGO_BIN_EXE_nanoflash"))
        .args(["monitor", "--json", "--baud-rate", "fast"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    let value: Value = serde_json::from_str(stdout.trim_end()).unwrap();
    assert_eq!(value["event"], "error", "{stdout}");
    assert!(value["timestamp"].as_str().unwrap().ends_with('Z'));
    let message = value["errors"][0]["message"].as_str().unwrap();
    assert!(message.contains("baud"), "{message}");
}

/// `run --json` writes JSON lines too, so an argument error is one line, as for `monitor`. With
/// `--no-monitor`, `run --json` writes one document, and so does its argument error.
#[test]
fn run_argument_errors_follow_the_output_of_run() {
    let output = Command::new(env!("CARGO_BIN_EXE_nanoflash"))
        .args(["run", "--json", "--bogus"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    let value: Value = serde_json::from_str(stdout.trim_end()).unwrap();
    assert_eq!(value["event"], "error", "{stdout}");
    assert!(value["timestamp"].as_str().unwrap().ends_with('Z'));
    let message = value["errors"][0]["message"].as_str().unwrap();
    assert!(message.contains("bogus"), "{message}");

    let output = Command::new(env!("CARGO_BIN_EXE_nanoflash"))
        .args(["run", "--json", "--no-monitor", "--bogus"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    let value: Value = serde_json::from_str(&text(&output.stdout)).unwrap();
    assert_eq!(value["ok"], false);
}

/// With `--raw` and standard input that is not a terminal, the bytes of standard input reach the
/// device unchanged: no line ending is added or changed, and 0x03 is not a quit byte. The
/// transcript fails the command when the device receives other bytes.
#[test]
fn monitor_raw_sends_the_bytes_of_a_pipe_unchanged() {
    let directory = scratch();
    let transcript = directory.path().join("raw-input.transcript");
    fs::write(
        &transcript,
        "! signals dtr=0 rts=0\n> \"a\\r\\nb\\n\\x03c\\x00\\xff\"\n< \"done\\r\\n\"\n",
    )
    .unwrap();
    let output = monitor_replaying(&transcript, b"a\r\nb\n\x03c\x00\xff", &["--raw"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    // The output keeps the line endings of the device: only a terminal in raw mode changes them.
    assert_eq!(text(&output.stdout), "done\r\n");
    let stderr = text(&output.stderr);
    // The notes end with a line feed alone: only a terminal in raw mode needs a carriage return.
    assert!(stderr.contains("Ctrl-C quits\n"), "{stderr}");
    assert!(!stderr.contains('\r'), "{stderr:?}");
}

#[test]
fn touch_rate_is_refused() {
    let board = nano_33_ble();
    let transcript = monitor_transcript("monitor-nano33ble.transcript");
    let output = monitor_replaying(
        &transcript,
        b"",
        &["--baud-rate", "1200", "--board", path_text(&board)],
    );
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert!(
        text(&output.stderr).contains("1200 baud asks the sketch to restart into its bootloader"),
        "{}",
        text(&output.stderr)
    );
}

// `nanoflash run`, the Cargo runner.

/// Runs `nanoflash <arguments>` with `stdin` as standard input.
fn run_replaying(arguments: &[&str], stdin: &[u8]) -> Output {
    use std::io::Write;
    let directory = scratch();
    let mut child = Command::new(env!("CARGO_BIN_EXE_nanoflash"))
        .env("TMPDIR", directory.path())
        .env_remove("CARGO_MANIFEST_DIR")
        .env_remove("CARGO_MANIFEST_PATH")
        .args(arguments)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("the nanoflash binary runs");
    let mut input = child.stdin.take().unwrap();
    // The command may end before it reads everything.
    let _ = input.write_all(stdin);
    drop(input);
    child.wait_with_output().unwrap()
}

fn run_transcript() -> PathBuf {
    monitor_transcript("run-nano33ble.transcript")
}

#[test]
fn run_flashes_then_monitors() {
    let board = nano_33_ble();
    let transcript = run_transcript();
    let application = images("application.elf");
    let output = run_replaying(
        &[
            "run",
            path_text(&application),
            "--board",
            path_text(&board),
            "--replay",
            path_text(&transcript),
        ],
        b"",
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(
        stdout.starts_with("flashed arduino-nano-33-ble (nrf52840, 1 MiB)\n"),
        "{stdout}"
    );
    assert!(
        stdout.contains("  0x10000  application  8 KiB\n"),
        "{stdout}"
    );
    assert!(stdout.contains("verified\n"), "{stdout}");
    assert!(stdout.ends_with("hello from the sketch\r\n"), "{stdout}");
    let stderr = text(&output.stderr);
    assert!(stderr.contains("writing at 0x10000"), "{stderr}");
    assert!(stderr.contains("monitoring "), "{stderr}");
}

#[test]
fn run_json_lines() {
    let board = nano_33_ble();
    let transcript = run_transcript();
    let application = images("application.elf");
    let output = run_replaying(
        &[
            "run",
            path_text(&application),
            "--board",
            path_text(&board),
            "--replay",
            path_text(&transcript),
            "--json",
        ],
        b"",
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    let values: Vec<Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(values[0]["event"], "flashed", "{stdout}");
    assert_eq!(values[0]["report"]["images"][0]["offset"], 65536);
    assert_eq!(values[0]["report"]["board"], "arduino-nano-33-ble");
    assert_eq!(values[1]["event"], "connected", "{stdout}");
    assert_eq!(values[2]["line"], "hello from the sketch", "{stdout}");
    assert_eq!(values.len(), 3, "{stdout}");
}

// The end conditions of `nanoflash run`.

/// Runs `nanoflash run` on the Nano 33 BLE fixture with `transcript`, then `extra`.
fn run_ending(transcript: &str, extra: &[&str]) -> Output {
    let board = nano_33_ble();
    let transcript = monitor_transcript(transcript);
    let application = images("application.elf");
    let mut arguments = vec![
        "run",
        path_text(&application),
        "--board",
        path_text(&board),
        "--replay",
        path_text(&transcript),
        "--progress",
        "quiet",
    ];
    arguments.extend_from_slice(extra);
    run_replaying(&arguments, b"")
}

/// The last line of the standard error of `output`.
fn last_note(output: &Output) -> String {
    text(&output.stderr)
        .lines()
        .last()
        .unwrap_or_default()
        .to_string()
}

#[test]
fn run_passes_when_the_until_text_appears() {
    let output = run_ending(
        "run-tests-passed.transcript",
        &["--until", "all tests passed"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(
        stdout.ends_with("test two ... ok\r\nall tests passed\r\n"),
        "{stdout}"
    );
    assert_eq!(
        last_note(&output),
        "result: passed, found \"all tests passed\""
    );
}

#[test]
fn run_fails_when_a_fail_on_text_appears() {
    let output = run_ending(
        "run-tests-failed.transcript",
        &[
            "--until",
            "all tests passed",
            "--fail-on",
            "error",
            "--fail-on",
            "panicked",
        ],
    );
    assert_eq!(output.status.code(), Some(4), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(stdout.ends_with("main.rs:12\r\n"), "{stdout}");
    assert_eq!(last_note(&output), "result: failed, found \"panicked\"");
}

#[test]
fn run_checks_fail_on_before_until_on_the_same_line() {
    let output = run_ending(
        "run-tests-both.transcript",
        &["--until", "all tests passed", "--fail-on", "panicked"],
    );
    assert_eq!(output.status.code(), Some(4), "{}", text(&output.stderr));
    assert_eq!(last_note(&output), "result: failed, found \"panicked\"");
}

#[test]
fn run_times_out_when_the_until_text_does_not_appear() {
    // The replay ends before the limit: a replayed session counts as the end of the time.
    let output = run_ending(
        "run-nano33ble.transcript",
        &["--until", "all tests passed", "--timeout", "60s"],
    );
    assert_eq!(output.status.code(), Some(5), "{}", text(&output.stderr));
    assert_eq!(
        last_note(&output),
        "result: timed-out, did not find \"all tests passed\" before the replay ended"
    );
}

#[test]
fn run_with_a_timeout_and_no_until_text_passes() {
    let output = run_ending(
        "run-nano33ble.transcript",
        &["--fail-on", "panicked", "--timeout", "10s"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(last_note(&output), "result: passed, the replay ended");
    let output = run_ending("run-nano33ble.transcript", &["--timeout", "2m"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
}

#[test]
fn run_fails_on_a_text_before_the_time_limit() {
    let output = run_ending(
        "run-tests-failed.transcript",
        &["--fail-on", "panicked", "--timeout", "60s"],
    );
    assert_eq!(output.status.code(), Some(4), "{}", text(&output.stderr));
}

#[test]
fn run_ends_with_an_error_and_no_result_after_the_device_left() {
    let output = run_ending(
        "run-device-leaves.transcript",
        &["--until", "all tests passed", "--fail-on", "panicked"],
    );
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
    let stderr = text(&output.stderr);
    assert!(stderr.contains("the device left"), "{stderr}");
    assert!(stderr.contains("error: "), "{stderr}");
    assert!(!stderr.contains("result: "), "{stderr}");
}

#[test]
fn run_time_limit_with_no_device_is_an_error_not_a_pass() {
    // The device never comes back after the flash. The limit passes while the monitor waits for
    // it: no line was ever read, so the run has no evidence and must not pass.
    for extra in [
        &["--fail-on", "panicked", "--timeout", "300ms"][..],
        &["--until", "all tests passed", "--timeout", "300ms"][..],
    ] {
        let output = run_ending("run-never-comes-back.transcript", extra);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{extra:?}: {}",
            text(&output.stderr)
        );
        let stderr = text(&output.stderr);
        assert!(stderr.contains("2341:805a"), "{extra:?}: {stderr}");
        assert!(!stderr.contains("result: "), "{extra:?}: {stderr}");
    }
    let output = run_ending(
        "run-never-comes-back.transcript",
        &["--fail-on", "panicked", "--timeout", "300ms", "--json"],
    );
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    let last: Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(last["event"], "error", "{stdout}");
    assert!(!stdout.contains("\"event\":\"result\""), "{stdout}");
}

#[test]
fn a_failed_run_still_needs_its_transcript_read_to_the_end() {
    // The run fails on its second line and leaves the third unread. A transcript that is not
    // used up is the error to report, with the code of the device. No result is shown: the
    // error is the last output.
    let output = run_ending("run-tests-failed.transcript", &["--fail-on", "test one"]);
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
    let stderr = text(&output.stderr);
    assert!(!stderr.contains("result: "), "{stderr}");
    assert!(last_note(&output).starts_with("error: "), "{stderr}");
    assert!(
        last_note(&output).contains("the session ended before"),
        "{stderr}"
    );

    let output = run_ending(
        "run-tests-failed.transcript",
        &["--fail-on", "test one", "--json"],
    );
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(!stdout.contains("\"event\":\"result\""), "{stdout}");
    let last: Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(last["event"], "error", "{stdout}");
}

#[test]
fn run_ends_with_a_json_result() {
    let output = run_ending(
        "run-tests-passed.transcript",
        &["--until", "all tests passed", "--json"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    let values: Vec<Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let last = values.last().unwrap();
    assert_eq!(last["event"], "result", "{stdout}");
    assert_eq!(last["result"], "passed");
    assert_eq!(last["matched"], "all tests passed");
    assert_eq!(last["line"], "all tests passed");
    assert!(last["timestamp"].as_str().unwrap().ends_with('Z'));
    let results = values
        .iter()
        .filter(|value| value["event"] == "result")
        .count();
    assert_eq!(results, 1, "{stdout}");

    let output = run_ending(
        "run-tests-failed.transcript",
        &["--fail-on", "panicked", "--json"],
    );
    assert_eq!(output.status.code(), Some(4), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    let last: Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(last["result"], "failed", "{stdout}");
    assert_eq!(last["matched"], "panicked");
    assert_eq!(last["line"], "thread main panicked at src/main.rs:12");

    let output = run_ending(
        "run-nano33ble.transcript",
        &["--until", "never", "--timeout", "5s", "--json"],
    );
    assert_eq!(output.status.code(), Some(5), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    let last: Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(last["result"], "timed-out", "{stdout}");
    assert!(last.get("matched").is_none());
}

#[test]
fn run_with_a_device_that_leaves_ends_with_a_json_error() {
    let output = run_ending(
        "run-device-leaves.transcript",
        &["--until", "all tests passed", "--json"],
    );
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    let last: Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(last["event"], "error", "{stdout}");
    assert!(!stdout.contains("\"event\":\"result\""), "{stdout}");
}

#[test]
fn run_without_end_conditions_prints_no_result() {
    let output = run_ending("run-nano33ble.transcript", &[]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(!text(&output.stderr).contains("result: "));
}

#[test]
fn run_works_without_a_terminal_and_without_input() {
    // Standard input is closed, as in a CI job: the end conditions need no console input.
    let board = nano_33_ble();
    let transcript = monitor_transcript("run-tests-passed.transcript");
    let application = images("application.elf");
    let directory = scratch();
    let output = Command::new(env!("CARGO_BIN_EXE_nanoflash"))
        .env("TMPDIR", directory.path())
        .env_remove("CARGO_MANIFEST_DIR")
        .env_remove("CARGO_MANIFEST_PATH")
        .args([
            "run",
            path_text(&application),
            "--board",
            path_text(&board),
            "--replay",
            path_text(&transcript),
            "--progress",
            "quiet",
            "--until",
            "all tests passed",
            "--timeout",
            "30s",
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(
        last_note(&output).starts_with("result: passed"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn the_end_conditions_are_refused_before_the_device_is_touched() {
    let cases: [(&[&str], &str); 5] = [
        (
            &["--timeout", "soon"],
            "--timeout: \"soon\" is not a duration",
        ),
        (&["--timeout", "0s"], "--timeout: \"0s\" is zero"),
        (&["--timeout", "30"], "--timeout: \"30\" has no known unit"),
        (&["--until", ""], "--until needs a text"),
        (
            &["--fail-on", "x", "--fail-on", ""],
            "--fail-on needs a text",
        ),
    ];
    for (extra, message) in cases {
        let output = run_ending("run-tests-passed.transcript", extra);
        assert_eq!(output.status.code(), Some(1), "{extra:?}");
        let stderr = text(&output.stderr);
        assert!(stderr.contains(message), "{extra:?}: {stderr}");
        assert!(output.stdout.is_empty(), "{extra:?}");
    }
}

#[test]
fn the_end_conditions_conflict_with_no_monitor() {
    for extra in [["--until", "x"], ["--fail-on", "x"], ["--timeout", "5s"]] {
        let mut arguments = vec!["--no-monitor"];
        arguments.extend_from_slice(&extra);
        let output = run_ending("run-tests-passed.transcript", &arguments);
        assert_eq!(output.status.code(), Some(1), "{extra:?}");
    }
}

#[test]
fn monitor_ends_with_the_same_conditions() {
    let board = nano_33_ble();
    let transcript = monitor_transcript("monitor-nano33ble.transcript");
    let output = monitor_replaying(
        &transcript,
        b"ping\n",
        &["--board", path_text(&board), "--until", "again"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "boot\r\npong\r\nagain\r\n");
    assert_eq!(last_note(&output), "result: passed, found \"again\"");

    let output = monitor_replaying(
        &transcript,
        b"ping\n",
        &["--board", path_text(&board), "--fail-on", "again", "--json"],
    );
    assert_eq!(output.status.code(), Some(4), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    let last: Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(last["result"], "failed", "{stdout}");
}

#[test]
fn run_without_monitor_is_flash() {
    let board = nano_33_ble();
    let transcript = samba_transcript("flash-nano33ble.transcript");
    let application = images("application.elf");
    let run = run_replaying(
        &[
            "run",
            path_text(&application),
            "--board",
            path_text(&board),
            "--replay",
            path_text(&transcript),
            "--no-monitor",
            "--json",
        ],
        b"",
    );
    let flash = run_replaying(
        &[
            "flash",
            "--board",
            path_text(&board),
            "--replay",
            path_text(&transcript),
            "--json",
        ],
        b"",
    );
    assert_eq!(run.status.code(), Some(0), "{}", text(&run.stderr));
    assert_eq!(flash.status.code(), Some(0), "{}", text(&flash.stderr));
    assert_eq!(text(&run.stdout), text(&flash.stdout));
    assert!(run.stderr.is_empty(), "{}", text(&run.stderr));
}

#[test]
fn run_without_monitor_prints_the_sentences_of_flash() {
    let board = nano_33_ble();
    let transcript = samba_transcript("flash-nano33ble.transcript");
    let application = images("application.elf");
    let run = run_replaying(
        &[
            "run",
            path_text(&application),
            "--board",
            path_text(&board),
            "--replay",
            path_text(&transcript),
            "--no-monitor",
        ],
        b"",
    );
    let flash = run_replaying(
        &[
            "flash",
            "--board",
            path_text(&board),
            "--replay",
            path_text(&transcript),
        ],
        b"",
    );
    assert_eq!(run.status.code(), Some(0), "{}", text(&run.stderr));
    assert_eq!(text(&run.stdout), text(&flash.stdout));
    assert_eq!(text(&run.stderr), text(&flash.stderr));
}

#[test]
fn options_after_the_image() {
    // Cargo runs `runner <options of the runner> <executable> <arguments after --, if any>`.
    let board = nano_33_ble();
    let transcript = samba_transcript("flash-nano33ble.transcript");
    let application = images("application.elf");
    let output = run_replaying(
        &[
            "run",
            "--board",
            path_text(&board),
            path_text(&application),
            "--replay",
            path_text(&transcript),
            "--no-monitor",
            "--progress",
            "quiet",
        ],
        b"",
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(text(&output.stdout).starts_with("flashed "));
}

#[test]
fn run_refuses_an_ambiguous_board() {
    let directory = scratch();
    let manifest = directory.path().join("two.toml");
    fs::write(
        &manifest,
        "[[board]]\nidentifier = \"a\"\nprotocol = \"samba\"\nchip = \"c\"\n\n\
         [[board]]\nidentifier = \"b\"\nprotocol = \"samba\"\nchip = \"c\"\n",
    )
    .unwrap();
    let transcript = run_transcript();
    let application = images("application.elf");
    let output = run_replaying(
        &[
            "run",
            path_text(&application),
            "--board",
            path_text(&manifest),
            "--replay",
            path_text(&transcript),
        ],
        b"",
    );
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert!(output.stdout.is_empty(), "{}", text(&output.stdout));
    assert!(
        text(&output.stderr).contains(
            "error: the manifest lists several boards (\"a\", \"b\"): pass --board-identifier to say which one the image is for"
        ),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn run_errors_are_json_lines() {
    let directory = scratch();
    let manifest = directory.path().join("two.toml");
    fs::write(
        &manifest,
        "[[board]]\nidentifier = \"a\"\nprotocol = \"samba\"\nchip = \"c\"\n\n\
         [[board]]\nidentifier = \"b\"\nprotocol = \"samba\"\nchip = \"c\"\n",
    )
    .unwrap();
    let transcript = run_transcript();
    let application = images("application.elf");
    let arguments = [
        "run",
        path_text(&application),
        "--board",
        path_text(&manifest),
        "--replay",
        path_text(&transcript),
    ];
    let lines = run_replaying(&[&arguments[..], &["--json"]].concat(), b"");
    assert_eq!(lines.status.code(), Some(1), "{}", text(&lines.stderr));
    let stdout = text(&lines.stdout);
    let value: Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(value["event"], "error", "{stdout}");
    // Without the monitor, a failure is one document, as for `flash`.
    let document = run_replaying(&[&arguments[..], &["--json", "--no-monitor"]].concat(), b"");
    assert_eq!(
        document.status.code(),
        Some(1),
        "{}",
        text(&document.stderr)
    );
    let value: Value = serde_json::from_slice(&document.stdout).unwrap();
    assert_eq!(value["ok"], false);
}

#[test]
fn run_touch_rate_is_refused() {
    let board = nano_33_ble();
    let transcript = run_transcript();
    let application = images("application.elf");
    let output = run_replaying(
        &[
            "run",
            path_text(&application),
            "--board",
            path_text(&board),
            "--replay",
            path_text(&transcript),
            "--baud-rate",
            "1200",
        ],
        b"",
    );
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("1200 baud asks the sketch to restart into its bootloader"),
        "{stderr}"
    );
    assert!(!stderr.contains("connecting"), "{stderr}");
}

/// As `monitor_raw_sends_the_bytes_of_a_pipe_unchanged`, for `run`: it flashes, then sends the
/// bytes of the pipe unchanged.
#[test]
fn run_raw_sends_the_bytes_of_a_pipe_unchanged() {
    let board = nano_33_ble();
    let directory = scratch();
    let transcript = directory.path().join("run-raw-input.transcript");
    let flashing = fs::read_to_string(run_transcript()).unwrap();
    // The device reads one line ending in a carriage return and a line feed, then answers.
    fs::write(
        &transcript,
        format!("{flashing}> \"go\\r\\n\\x03\"\n< \"went\\r\\n\"\n"),
    )
    .unwrap();
    let application = images("application.elf");
    let output = run_replaying(
        &[
            "run",
            path_text(&application),
            "--board",
            path_text(&board),
            "--replay",
            path_text(&transcript),
            "--raw",
        ],
        b"go\r\n\x03",
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(
        stdout.ends_with("hello from the sketch\r\nwent\r\n"),
        "{stdout}"
    );
}

/// `run --json --raw` with a pipe, as the hardware test server starts it: the bytes reach the
/// device unchanged, standard output has only JSON lines and standard error has no note.
#[test]
fn run_json_raw_sends_the_bytes_of_a_pipe_unchanged() {
    let board = nano_33_ble();
    let directory = scratch();
    let transcript = directory.path().join("run-json-raw-input.transcript");
    let flashing = fs::read_to_string(run_transcript()).unwrap();
    fs::write(
        &transcript,
        format!("{flashing}> \"go\\r\\n\\x03\"\n< \"went\\r\\n\"\n"),
    )
    .unwrap();
    let application = images("application.elf");
    let output = run_replaying(
        &[
            "run",
            path_text(&application),
            "--board",
            path_text(&board),
            "--replay",
            path_text(&transcript),
            "--raw",
            "--json",
        ],
        b"go\r\n\x03",
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    for line in stdout.lines() {
        serde_json::from_str::<serde_json::Value>(line)
            .unwrap_or_else(|error| panic!("{error}: {line}"));
    }
    assert!(stdout.contains("went"), "{stdout}");
    assert_eq!(text(&output.stderr), "");
}

/// The `line` records of the JSON lines in `stdout`, as pairs of the text and `complete`.
fn line_records(stdout: &str) -> Vec<(String, bool)> {
    stdout
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|value| value["event"].is_null())
        .filter_map(|value| {
            let text = value["line"].as_str()?.to_string();
            Some((text, value["complete"].as_bool().unwrap_or(true)))
        })
        .collect()
}

/// `monitor --json --raw` with a device that prints a prompt without a line feed: the prompt is a
/// record with `"complete": false`, and the next bytes start a new record. A replay gives out the
/// prompt when the transcript waits for input, so the records do not depend on when the input
/// comes. Without `--raw`, the prompt and the echo are one line.
#[test]
fn monitor_json_raw_gives_out_a_prompt_when_the_replay_waits() {
    let directory = scratch();
    let transcript = directory.path().join("prompt.transcript");
    fs::write(
        &transcript,
        "! signals dtr=0 rts=0\n< \"$ \"\n> \"ls\\n\"\n< \"ls\\r\\na b\\r\\n\"\n",
    )
    .unwrap();
    let output = run_replaying(
        &[
            "monitor",
            "--replay",
            path_text(&transcript),
            "--json",
            "--raw",
        ],
        b"ls\n",
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        line_records(&text(&output.stdout)),
        [
            ("$ ".to_string(), false),
            ("ls".to_string(), true),
            ("a b".to_string(), true)
        ]
    );
    // Without `--raw`, the monitor gives out whole lines only.
    let output = run_replaying(
        &["monitor", "--replay", path_text(&transcript), "--json"],
        b"ls\n",
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        line_records(&text(&output.stdout)),
        [("$ ls".to_string(), true), ("a b".to_string(), true)]
    );
}

/// `run --json --raw`, as the hardware test server starts it: `--until` sees the whole line that
/// an idle flush split into two records.
#[test]
fn run_json_raw_matches_a_text_across_the_records_of_a_line() {
    let board = nano_33_ble();
    let directory = scratch();
    let transcript = directory.path().join("run-prompt.transcript");
    let flashing = fs::read_to_string(run_transcript()).unwrap();
    fs::write(
        &transcript,
        format!("{flashing}< \"$ \"\n> \"ls\\n\"\n< \"ls\\r\\n\"\n"),
    )
    .unwrap();
    let application = images("application.elf");
    let output = run_replaying(
        &[
            "run",
            path_text(&application),
            "--board",
            path_text(&board),
            "--replay",
            path_text(&transcript),
            "--raw",
            "--json",
            "--until",
            "$ ls",
        ],
        b"ls\n",
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert_eq!(
        line_records(&stdout),
        [
            ("hello from the sketch".to_string(), true),
            ("$ ".to_string(), false),
            ("ls".to_string(), true),
        ]
    );
    let last: Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(last["result"], "passed");
    assert_eq!(last["matched"], "$ ls");
}

#[cfg(unix)]
mod pseudo_terminal {
    use super::*;
    use serialport::{SerialPort, TTYPort};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::{Child, Stdio};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    /// Kills the child when a test fails before it ended.
    struct Guard(Child);

    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn wait_for_exit(guard: &mut Guard, seconds: u64) -> std::process::ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        loop {
            if let Some(status) = guard.0.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "the command did not end");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn monitor_on_a_pseudo_terminal() {
        let (mut master, slave) = TTYPort::pair().unwrap();
        let name = slave.name().unwrap();
        drop(slave);
        let mut guard = Guard(
            Command::new(env!("CARGO_BIN_EXE_nanoflash"))
                .args(["monitor", "--port", &name, "--json"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let (sender, lines) = mpsc::channel();
        let stdout = guard.0.stdout.take().unwrap();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let stderr = guard.0.stderr.take().unwrap();
        let notes = std::thread::spawn(move || {
            let mut notes = String::new();
            let _ = BufReader::new(stderr).read_to_string(&mut notes);
            notes
        });
        let next = |lines: &mpsc::Receiver<String>| -> Value {
            let line = lines
                .recv_timeout(Duration::from_secs(5))
                .expect("a line of output within 5 s");
            serde_json::from_str(&line).unwrap()
        };

        assert_eq!(next(&lines)["event"], "connected");
        master.write_all(b"hello\n").unwrap();
        assert_eq!(next(&lines)["line"], "hello");

        guard
            .0
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"ping\n")
            .unwrap();
        master.set_timeout(Duration::from_millis(100)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut received = Vec::new();
        let mut buffer = [0u8; 64];
        while !received.ends_with(b"ping\n") {
            assert!(Instant::now() < deadline, "received {received:?}");
            if let Ok(count) = master.read(&mut buffer) {
                received.extend_from_slice(&buffer[..count]);
            }
        }

        let status = Command::new("kill")
            .args(["-INT", &guard.0.id().to_string()])
            .status()
            .unwrap();
        assert!(status.success());
        let status = wait_for_exit(&mut guard, 5);
        assert_eq!(status.code(), Some(0));
        let notes = notes.join().unwrap();
        // A pseudo-terminal may refuse the modem lines, which is only noted.
        assert!(
            !notes.contains("error:") || notes.contains("could not set DTR and RTS"),
            "{notes}"
        );
    }

    // `stty -F` is the form of GNU `stty`; the restore test runs on Linux only.
    #[cfg(target_os = "linux")]
    fn stty_state(name: &str) -> String {
        let output = Command::new("stty")
            .args(["-F", name, "-g"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", text(&output.stderr));
        text(&output.stdout)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn raw_mode_is_restored_when_the_command_ends() {
        let (master, slave) = TTYPort::pair().unwrap();
        let name = slave.name().unwrap();
        // Start from an ordinary terminal state, so that raw mode is a change.
        let status = Command::new("stty")
            .args(["-F", &name, "sane"])
            .status()
            .unwrap();
        assert!(status.success());
        let before = stty_state(&name);

        // The transcript expects a key that is never typed, so the command runs until a signal
        // stops it; the transcript is then not used up and the command fails.
        let directory = scratch();
        let transcript = directory.path().join("expects-key.transcript");
        fs::write(
            &transcript,
            "! identity 2341:805a\n! signals dtr=1 rts=0\n< \"hi\\r\\n\"\n> \"x\"\n",
        )
        .unwrap();
        let board = nano_33_ble();
        let terminal = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&name)
            .unwrap();
        let mut guard = Guard(
            Command::new(env!("CARGO_BIN_EXE_nanoflash"))
                .args([
                    "monitor",
                    "--raw",
                    "--board",
                    path_text(&board),
                    "--replay",
                    path_text(&transcript),
                ])
                .stdin(Stdio::from(terminal))
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        // Raw mode is on while the command runs.
        let deadline = Instant::now() + Duration::from_secs(5);
        while stty_state(&name) == before {
            assert!(Instant::now() < deadline, "raw mode was never enabled");
            std::thread::sleep(Duration::from_millis(20));
        }
        let status = Command::new("kill")
            .args(["-INT", &guard.0.id().to_string()])
            .status()
            .unwrap();
        assert!(status.success());
        let status = wait_for_exit(&mut guard, 10);
        assert_eq!(status.code(), Some(2));
        // A signal does not leave the terminal in raw mode.
        assert_eq!(stty_state(&name), before);
        drop(master);
        drop(slave);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn run_raw_flashes_on_a_normal_terminal_and_restores_it() {
        let (master, slave) = TTYPort::pair().unwrap();
        let name = slave.name().unwrap();
        let status = Command::new("stty")
            .args(["-F", &name, "sane"])
            .status()
            .unwrap();
        assert!(status.success());
        let before = stty_state(&name);

        // The transcript of `run`, then a key that is never typed: the monitor runs until a
        // signal stops it.
        let directory = scratch();
        let transcript = directory.path().join("run-expects-key.transcript");
        let mut text = fs::read_to_string(run_transcript()).unwrap();
        text.push_str("> \"x\"\n");
        fs::write(&transcript, text).unwrap();
        let board = nano_33_ble();
        let application = images("application.elf");
        let terminal = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&name)
            .unwrap();
        let mut guard = Guard(
            Command::new(env!("CARGO_BIN_EXE_nanoflash"))
                .args([
                    "run",
                    path_text(&application),
                    "--board",
                    path_text(&board),
                    "--raw",
                    "--replay",
                    path_text(&transcript),
                ])
                .stdin(Stdio::from(terminal))
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let mut stdout = guard.0.stdout.take().unwrap();
        let output = std::thread::spawn(move || {
            let mut output = String::new();
            let _ = stdout.read_to_string(&mut output);
            output
        });
        let mut stderr = guard.0.stderr.take().unwrap();
        let notes = std::thread::spawn(move || {
            let mut notes = String::new();
            let _ = stderr.read_to_string(&mut notes);
            notes
        });
        // Raw mode comes on only after the flash, and it stays on while the monitor runs.
        let deadline = Instant::now() + Duration::from_secs(10);
        while stty_state(&name) == before {
            assert!(Instant::now() < deadline, "raw mode was never enabled");
            std::thread::sleep(Duration::from_millis(20));
        }
        let status = Command::new("kill")
            .args(["-INT", &guard.0.id().to_string()])
            .status()
            .unwrap();
        assert!(status.success());
        let status = wait_for_exit(&mut guard, 10);
        assert_eq!(status.code(), Some(2));
        // The progress was written while the terminal was still normal, and the report and the
        // output of the board came after the flash.
        let notes = notes.join().unwrap();
        assert!(notes.contains("writing at 0x10000"), "{notes}");
        let output = output.join().unwrap();
        assert!(
            output.starts_with("flashed arduino-nano-33-ble (nrf52840, 1 MiB)\n"),
            "{output}"
        );
        assert!(output.contains("hello from the sketch"), "{output}");
        // A signal does not leave the terminal in raw mode.
        assert_eq!(stty_state(&name), before);
        drop(master);
        drop(slave);
    }
}

// The board of a Cargo package, when no --board is given.

fn package_directory(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/packages")
        .join(name)
}

/// Runs `nanoflash <arguments>` in `directory`, with the Cargo variables of `variables` and no
/// other: the test process itself runs under Cargo, which sets them.
fn run_in(directory: &Path, variables: &[(&str, &Path)], arguments: &[&str]) -> Output {
    run_in_with_input(directory, variables, arguments, b"")
}

/// As [`run_in`], with `stdin` as standard input.
fn run_in_with_input(
    directory: &Path,
    variables: &[(&str, &Path)],
    arguments: &[&str],
    stdin: &[u8],
) -> Output {
    use std::io::Write;
    let temporary = scratch();
    let mut command = Command::new(env!("CARGO_BIN_EXE_nanoflash"));
    command
        .current_dir(directory)
        .env("TMPDIR", temporary.path())
        .env_remove("CARGO_MANIFEST_DIR")
        .env_remove("CARGO_MANIFEST_PATH")
        .args(arguments)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    for (name, value) in variables {
        command.env(name, value);
    }
    let mut child = command.spawn().expect("the nanoflash binary runs");
    let mut input = child.stdin.take().unwrap();
    // The command may end before it reads everything.
    let _ = input.write_all(stdin);
    drop(input);
    child.wait_with_output().unwrap()
}

/// The path as the command sees it: its working directory has no symbolic link.
fn real(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap()
}

fn nano_33_ble_flash_transcript() -> PathBuf {
    samba_transcript("flash-nano33ble.transcript")
}

#[test]
fn flash_takes_the_board_of_the_package() {
    let transcript = nano_33_ble_flash_transcript();
    // From a subdirectory: the board path is relative to the Cargo.toml, not to the directory.
    let output = run_in(
        &package_directory("firmware").join("src"),
        &[],
        &["flash", "--replay", path_text(&transcript), "--json"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let document = document(&output);
    assert_eq!(document["ok"], true);
    assert_eq!(document["report"]["board"], "arduino-nano-33-ble");
}

#[test]
fn an_explicit_board_wins_over_the_package() {
    let transcript = nano_33_ble_flash_transcript();
    let board = boards(USB_BOARD);
    let output = run_in(
        &package_directory("firmware"),
        &[],
        &[
            "flash",
            "--board",
            path_text(&board),
            "--replay",
            path_text(&transcript),
        ],
    );
    // The board of the package would flash this transcript; the Espressif board does not.
    assert_ne!(output.status.code(), Some(0));
    assert!(
        !text(&output.stdout).contains("arduino-nano-33-ble"),
        "{}",
        text(&output.stdout)
    );
}

#[test]
fn the_runner_finds_the_package_from_cargo() {
    let transcript = nano_33_ble_flash_transcript();
    let application = images("application.elf");
    let directory = package_directory("firmware");
    let cargo_toml = directory.join("Cargo.toml");
    let working_directory = Path::new(env!("CARGO_TARGET_TMPDIR"));
    for variables in [
        [("CARGO_MANIFEST_DIR", directory.as_path())],
        [("CARGO_MANIFEST_PATH", cargo_toml.as_path())],
    ] {
        let output = run_in(
            working_directory,
            &variables,
            &[
                "run",
                path_text(&application),
                "--no-monitor",
                "--replay",
                path_text(&transcript),
                "--json",
            ],
        );
        assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
        assert_eq!(document(&output)["report"]["board"], "arduino-nano-33-ble");
    }
}

#[test]
fn no_board_names_the_cargo_toml() {
    let transcript = nano_33_ble_flash_transcript();
    let plain = real(&package_directory("plain"));
    let output = run_in(&plain, &[], &["flash", "--replay", path_text(&transcript)]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_eq!(
        text(&output.stderr),
        format!(
            "error: no board: pass --board <MANIFEST>, or add to {}: [package.metadata.nanoflash] board = \"boards/board.toml\"\n",
            plain.join("Cargo.toml").display()
        )
    );
    // The first Cargo.toml decides: the virtual workspace of this repository names no board.
    let root = real(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    let output = run_in(
        &root,
        &[],
        &["flash", "--replay", path_text(&transcript), "--json"],
    );
    assert_eq!(output.status.code(), Some(1));
    let message = document(&output)["errors"][0]["message"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        message.contains(&format!("add to {}:", root.join("Cargo.toml").display())),
        "{message}"
    );
}

#[test]
fn a_wrong_package_is_explained() {
    let directory = scratch();
    fs::write(
        directory.path().join("Cargo.toml"),
        "[package]\nname = \"wrong\"\n\n[package.metadata.nanoflash]\nport = \"x\"\n",
    )
    .unwrap();
    let transcript = nano_33_ble_flash_transcript();
    let output = run_in(
        directory.path(),
        &[],
        &["flash", "--replay", path_text(&transcript)],
    );
    assert_eq!(output.status.code(), Some(1));
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("Cargo.toml: [package.metadata.nanoflash] has an unknown key \"port\""),
        "{stderr}"
    );
}

#[test]
fn board_identifier_overrides_the_metadata() {
    let directory = scratch();
    let board = boards("nano33ble.toml");
    fs::write(
        directory.path().join("Cargo.toml"),
        format!(
            "[package]\nname = \"firmware\"\n\n[package.metadata.nanoflash]\nboard = {:?}\nboard-identifier = \"none-such\"\n",
            path_text(&board)
        ),
    )
    .unwrap();
    let transcript = nano_33_ble_flash_transcript();
    let output = run_in(
        directory.path(),
        &[],
        &["flash", "--replay", path_text(&transcript)],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        text(&output.stderr).contains("none-such"),
        "{}",
        text(&output.stderr)
    );
    let output = run_in(
        directory.path(),
        &[],
        &[
            "flash",
            "--board-identifier",
            "arduino-nano-33-ble",
            "--replay",
            path_text(&transcript),
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
}

#[test]
fn layout_check_of_the_package() {
    let output = run_in(
        &package_directory("firmware"),
        &[],
        &["layout", "check", "--json"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let document = document(&output);
    assert_eq!(document["ok"], true);
    let partitions = document["report"]["partitions"].as_array().unwrap();
    let application = partitions
        .iter()
        .find(|partition| partition["name"] == "application")
        .expect("the application partition");
    // The layout is nrf52840-arduino: the application starts after the 64 KiB bootloader, and
    // application.bin (8 KiB, the image of the board manifest) leaves the rest as headroom.
    assert_eq!(application["offset"], 0x10000);
    assert_eq!(application["image_size"], 8192);
    assert_eq!(application["headroom"], 0xE0000 - 8192);
}

#[test]
fn layout_check_of_a_manifest_without_a_layout() {
    let board = boards("nano33ble.toml");
    let output = run_in(
        Path::new(env!("CARGO_TARGET_TMPDIR")),
        &[],
        &["layout", "check", "--manifest", path_text(&board), "--json"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(document(&output)["ok"], true);
}

#[test]
fn layout_check_of_the_package_takes_images() {
    let directory = scratch();
    let image = image_of(directory.path(), 4096);
    let argument = format!("application={}", path_text(&image));
    let output = run_in(
        &package_directory("firmware"),
        &[],
        &["layout", "check", "--image", &argument, "--json"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let document = document(&output);
    let application = document["report"]["partitions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|partition| partition["name"] == "application")
        .unwrap()
        .clone();
    assert_eq!(application["image_size"], 4096);
}

#[test]
fn layout_check_without_a_layout_and_without_a_board() {
    let output = run_in(&package_directory("plain"), &[], &["layout", "check"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        text(&output.stderr).starts_with("error: no board: pass --manifest <MANIFEST>"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn image_build_takes_the_board_of_the_package() {
    let directory = scratch();
    let destination = directory.path().join("flash.bin");
    let output = run_in(
        &package_directory("firmware"),
        &[],
        &[
            "image",
            "build",
            "--output",
            path_text(&destination),
            "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(document(&output)["ok"], true);
    assert!(fs::metadata(&destination).unwrap().len() > 0);
}

#[test]
fn monitor_takes_the_board_of_the_package() {
    let transcript = monitor_transcript("monitor-nano33ble.transcript");
    let output = run_in_with_input(
        &package_directory("firmware"),
        &[],
        &["monitor", "--replay", path_text(&transcript)],
        b"ping\n",
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "boot\r\npong\r\nagain\r\n");
}

#[test]
fn monitor_without_a_board_still_works() {
    let directory = scratch();
    let transcript = directory.path().join("no-board.transcript");
    fs::write(&transcript, "! signals dtr=0 rts=0\n< \"hi\\r\\n\"\n").unwrap();
    // A Cargo.toml without the table is no reason to refuse: the board is optional here.
    let output = run_in(
        &package_directory("plain"),
        &[],
        &["monitor", "--replay", path_text(&transcript)],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "hi\r\n");
}

#[test]
fn monitor_board_identifier_needs_a_board() {
    let directory = scratch();
    let transcript = directory.path().join("no-board.transcript");
    fs::write(&transcript, "! signals dtr=0 rts=0\n< \"hi\\r\\n\"\n").unwrap();
    let output = run_in(
        &package_directory("plain"),
        &[],
        &[
            "monitor",
            "--board-identifier",
            "x",
            "--replay",
            path_text(&transcript),
        ],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        text(&output.stderr).starts_with("error: no board: pass --board <MANIFEST>"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn layout_check_identifier_needs_a_manifest_with_a_layout_file() {
    let layout = fixture(ESP32);
    let output = run_in(
        &package_directory("firmware"),
        &[],
        &[
            "layout",
            "check",
            path_text(&layout),
            "--board-identifier",
            "arduino-nano-33-ble",
        ],
    );
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        text(&output.stderr),
        "error: --board-identifier needs --manifest when a layout file is given\n"
    );
}

/// Runs `cargo-nanoflash <arguments>` in `directory`, with no Cargo variable.
fn run_cargo_subcommand_in(directory: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cargo-nanoflash"))
        .current_dir(directory)
        .env_remove("CARGO_MANIFEST_DIR")
        .env_remove("CARGO_MANIFEST_PATH")
        .args(arguments)
        .output()
        .expect("the cargo-nanoflash binary runs")
}

fn run_cargo_subcommand(arguments: &[&str]) -> Output {
    run_cargo_subcommand_in(Path::new(env!("CARGO_MANIFEST_DIR")), arguments)
}

/// The two outputs hold the same standard output, standard error and exit code.
fn assert_same_output(subcommand: &Output, command: &Output) {
    assert_eq!(text(&subcommand.stdout), text(&command.stdout));
    assert_eq!(text(&subcommand.stderr), text(&command.stderr));
    assert_eq!(subcommand.status.code(), command.status.code());
}

#[test]
fn cargo_subcommand_matches_the_command() {
    let layout = fixture(ESP32);
    let subcommand = run_cargo_subcommand(&["nanoflash", "layout", "check", path_text(&layout)]);
    let command = run(&["layout", "check", path_text(&layout)]);
    assert_eq!(command.status.code(), Some(0));
    assert!(
        text(&command.stdout).contains("partition-table"),
        "{}",
        text(&command.stdout)
    );
    assert_same_output(&subcommand, &command);
}

#[test]
fn cargo_subcommand_without_its_name() {
    let layout = fixture(ESP32);
    let subcommand = run_cargo_subcommand(&["layout", "check", path_text(&layout)]);
    let command = run(&["layout", "check", path_text(&layout)]);
    assert_eq!(command.status.code(), Some(0));
    assert_same_output(&subcommand, &command);
}

#[test]
fn cargo_subcommand_drops_its_name_once() {
    // Only the first argument is the name Cargo adds: a second "nanoflash" is a bad command.
    let subcommand = run_cargo_subcommand(&["nanoflash", "nanoflash", "layout"]);
    let command = run(&["nanoflash", "layout"]);
    assert_eq!(command.status.code(), Some(1));
    assert_same_output(&subcommand, &command);
}

#[test]
fn cargo_subcommand_help_and_errors() {
    let version = run_cargo_subcommand(&["nanoflash", "--version"]);
    assert_eq!(version.status.code(), Some(0));
    assert_eq!(
        text(&version.stdout),
        format!("nanoflash {}\n", env!("CARGO_PKG_VERSION"))
    );
    assert_same_output(&version, &run(&["--version"]));
    assert_same_output(&run_cargo_subcommand(&["--version"]), &run(&["--version"]));
    assert_same_output(
        &run_cargo_subcommand(&["nanoflash", "--help"]),
        &run(&["--help"]),
    );
    // A bad option with --json: exit 1 and one JSON document, as `nanoflash` does.
    let subcommand = run_cargo_subcommand(&["nanoflash", "flash", "--bogus", "--json"]);
    let command = run(&["flash", "--bogus", "--json"]);
    assert_eq!(subcommand.status.code(), Some(1));
    assert!(subcommand.stderr.is_empty(), "{}", text(&subcommand.stderr));
    assert_eq!(document(&subcommand)["ok"], false);
    assert_same_output(&subcommand, &command);
    // The same without --json: the error and the usage on standard error.
    let subcommand = run_cargo_subcommand(&["nanoflash", "flash", "--bogus"]);
    let command = run(&["flash", "--bogus"]);
    assert_eq!(subcommand.status.code(), Some(1));
    assert_same_output(&subcommand, &command);
    // `monitor --json` reports a failure as a JSON line, with or without the name Cargo adds.
    // The lines differ by their time stamp only.
    let command = run(&["monitor", "--bogus", "--json"]);
    assert_eq!(command.status.code(), Some(1));
    let expected = json_line_without_timestamp(&command);
    assert_eq!(expected["event"], "error");
    for arguments in [
        &["nanoflash", "monitor", "--bogus", "--json"][..],
        &["monitor", "--bogus", "--json"][..],
    ] {
        let subcommand = run_cargo_subcommand(arguments);
        assert_eq!(subcommand.status.code(), Some(1));
        assert!(subcommand.stderr.is_empty(), "{}", text(&subcommand.stderr));
        assert_eq!(json_line_without_timestamp(&subcommand), expected);
    }
}

/// The one JSON line on standard output, without its time stamp.
fn json_line_without_timestamp(output: &Output) -> Value {
    let mut line = document(output);
    line.as_object_mut().unwrap().remove("timestamp").unwrap();
    line
}

#[cfg(unix)]
#[test]
fn cargo_subcommand_refuses_an_argument_that_is_not_unicode() {
    use std::os::unix::ffi::OsStrExt;
    let argument = std::ffi::OsStr::from_bytes(b"layout\xff");
    let subcommand = Command::new(env!("CARGO_BIN_EXE_cargo-nanoflash"))
        .args(["nanoflash"])
        .arg(argument)
        .output()
        .unwrap();
    let command = Command::new(env!("CARGO_BIN_EXE_nanoflash"))
        .arg(argument)
        .output()
        .unwrap();
    assert_eq!(command.status.code(), Some(1));
    assert!(!command.stderr.is_empty());
    assert_same_output(&subcommand, &command);
}

#[test]
fn cargo_subcommand_reads_the_package() {
    let transcript = nano_33_ble_flash_transcript();
    let output = run_cargo_subcommand_in(
        &package_directory("firmware").join("src"),
        &[
            "nanoflash",
            "flash",
            "--replay",
            path_text(&transcript),
            "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let document = document(&output);
    assert_eq!(document["ok"], true);
    assert_eq!(document["report"]["board"], "arduino-nano-33-ble");
}

// Reading the flash into a file.

fn recorded(group: &str, name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../nanoflash/tests/transcripts")
        .join(group)
        .join("recorded")
        .join(name)
}

/// Runs `nanoflash read` over the recorded `transcript` of `group` for `board`.
fn read_replaying(board: &str, group: &str, transcript: &str, extra: &[&str]) -> Output {
    let board = boards(board);
    let transcript = recorded(group, &format!("{transcript}.transcript"));
    let mut arguments = vec![
        "read",
        "--board",
        path_text(&board),
        "--replay",
        path_text(&transcript),
    ];
    arguments.extend_from_slice(extra);
    run(&arguments)
}

fn expected_bytes(group: &str, name: &str) -> Vec<u8> {
    fs::read(recorded(group, &format!("{name}.bin"))).unwrap()
}

/// The names in `directory`, to see that no temporary file stays.
fn names(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn read_writes_a_range_of_a_samd21() {
    let directory = scratch();
    let output_path = directory.path().join("range.bin");
    let output = read_replaying(
        "samd21-emulated.toml",
        "samba",
        "emulator-samd21-read",
        &[
            "--address",
            "0x1fc0",
            "--size",
            "0x100",
            "--output",
            path_text(&output_path),
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        fs::read(&output_path).unwrap(),
        expected_bytes("samba", "emulator-samd21-read")
    );
    let stdout = text(&output.stdout);
    assert!(
        stdout.starts_with("read flash 0x1fc0..0x20c0 (256 B) of samd21-emulated (samd21g18a) to "),
        "{stdout}"
    );
    assert!(stdout.trim_end().ends_with("range.bin"), "{stdout}");
    assert_eq!(names(directory.path()), ["range.bin"]);
}

#[test]
fn read_an_espressif_flash_through_the_rom_loader() {
    let directory = scratch();
    let output_path = directory.path().join("application.bin");
    let board = boards("esp32c3-emulated.toml");
    let transcript = transcript_path("read-esp32c3-qemu.transcript");
    let output = run(&[
        "read",
        "--board",
        path_text(&board),
        "--replay",
        path_text(&transcript),
        "--no-stub",
        "--baud-rate",
        "460800",
        "--address",
        "0x10000",
        "--size",
        "8192",
        "--output",
        path_text(&output_path),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        fs::read(&output_path).unwrap(),
        fs::read(images("application.bin")).unwrap()
    );
    let stdout = text(&output.stdout);
    assert!(
        stdout
            .starts_with("read flash 0x10000..0x12000 (8 KiB) of esp32c3-emulated (esp32-c3) to "),
        "{stdout}"
    );
    assert_eq!(names(directory.path()), ["application.bin"]);
}

#[test]
fn read_an_espressif_flash_through_the_flasher_stub() {
    // The stub is the default: the recording of the stub in QEMU replays without `--no-stub`.
    let directory = scratch();
    let output_path = directory.path().join("application.bin");
    let board = boards("esp32c3-emulated.toml");
    let transcript = transcript_path("read-stub-esp32c3-qemu.transcript");
    let output = run(&[
        "read",
        "--board",
        path_text(&board),
        "--replay",
        path_text(&transcript),
        "--baud-rate",
        "460800",
        "--address",
        "0x10000",
        "--size",
        "8192",
        "--output",
        path_text(&output_path),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        fs::read(&output_path).unwrap(),
        fs::read(images("application.bin")).unwrap()
    );
    // The board has no reset: the stub keeps running, and the command warns about it.
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains(
            "warning: the board did not leave its bootloader (the chip runs the flasher stub"
        ),
        "{stderr}"
    );
    assert_eq!(names(directory.path()), ["application.bin"]);
}

#[test]
fn read_with_no_stub_refuses_the_recording_of_the_stub() {
    // `--no-stub` sends the commands of the ROM loader, which the recording of the stub does not
    // have: the replay fails and no file is left.
    let directory = scratch();
    let output_path = directory.path().join("application.bin");
    let board = boards("esp32c3-emulated.toml");
    let transcript = transcript_path("read-stub-esp32c3-qemu.transcript");
    let output = run(&[
        "read",
        "--board",
        path_text(&board),
        "--replay",
        path_text(&transcript),
        "--no-stub",
        "--baud-rate",
        "460800",
        "--address",
        "0x10000",
        "--size",
        "8192",
        "--output",
        path_text(&output_path),
    ]);
    assert_ne!(output.status.code(), Some(0));
    assert!(names(directory.path()).is_empty());
}

#[test]
fn read_json_is_one_document() {
    let directory = scratch();
    let output_path = directory.path().join("range.bin");
    let output = read_replaying(
        "samd21-emulated.toml",
        "samba",
        "emulator-samd21-read",
        &[
            "--address",
            "8128",
            "--size",
            "256",
            "--output",
            path_text(&output_path),
            "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(output.stderr.is_empty());
    let document = document(&output);
    assert_eq!(document["ok"], true);
    let report = &document["report"];
    assert_eq!(report["board"], "samd21-emulated");
    assert_eq!(report["offset"], 0x1fc0);
    assert_eq!(report["size"], 0x100);
    assert_eq!(report["partition"], Value::Null);
    assert_eq!(report["warnings"].as_array().unwrap().len(), 0);
    assert_eq!(report["output"], path_text(&output_path));
}

#[test]
fn read_a_partition_of_an_avr_board() {
    let directory = scratch();
    let output_path = directory.path().join("bootloader.bin");
    let output = read_replaying(
        "uno-emulated.toml",
        "avr",
        "simavr-optiboot-read-partition",
        &[
            "--partition",
            "bootloader",
            "--output",
            path_text(&output_path),
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        fs::read(&output_path).unwrap(),
        expected_bytes("avr", "simavr-optiboot-read-partition")
    );
    let stdout = text(&output.stdout);
    assert!(
        stdout.starts_with("read partition \"bootloader\" 0x7e00..0x8000 (512 B) of uno-emulated"),
        "{stdout}"
    );
}

#[test]
fn read_refuses_an_existing_file_unless_forced() {
    let directory = scratch();
    let output_path = directory.path().join("range.bin");
    fs::write(&output_path, b"old").unwrap();
    let arguments = [
        "--address",
        "0x1fc0",
        "--size",
        "0x100",
        "--output",
        path_text(&output_path),
    ];
    // The transcript is not opened: the refusal comes before the device is touched.
    let output = read_replaying("samd21-emulated.toml", "samba", "missing", &arguments);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        text(&output.stderr).contains("pass --force"),
        "{}",
        text(&output.stderr)
    );
    assert_eq!(fs::read(&output_path).unwrap(), b"old");
    assert_eq!(names(directory.path()), ["range.bin"]);

    let mut forced = arguments.to_vec();
    forced.push("--force");
    let output = read_replaying(
        "samd21-emulated.toml",
        "samba",
        "emulator-samd21-read",
        &forced,
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        fs::read(&output_path).unwrap(),
        expected_bytes("samba", "emulator-samd21-read")
    );
    assert_eq!(names(directory.path()), ["range.bin"]);
}

#[test]
fn a_failed_read_leaves_no_file() {
    let directory = scratch();
    let output_path = directory.path().join("range.bin");
    // The device contradicts its own checksum: a verification failure, exit code 3.
    let transcript = directory.path().join("corrupt.transcript");
    let recorded_text =
        fs::read_to_string(recorded("samba", "emulator-samd21-read.transcript")).unwrap();
    let corrupt = recorded_text.replace("35 46 33 32 23", "35 46 33 33 23");
    assert_ne!(corrupt, recorded_text);
    fs::write(&transcript, corrupt).unwrap();
    let board = boards("samd21-emulated.toml");
    let output = run(&[
        "read",
        "--board",
        path_text(&board),
        "--replay",
        path_text(&transcript),
        "--address",
        "0x1fc0",
        "--size",
        "0x100",
        "--output",
        path_text(&output_path),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(3), "{}", text(&output.stderr));
    let document = document(&output);
    assert_eq!(document["ok"], false);
    assert_eq!(document["errors"][0]["kind"], "read-checksum-mismatch");
    assert!(!output_path.exists());
    assert_eq!(names(directory.path()), ["corrupt.transcript"]);
}

#[test]
fn read_names_the_boards_that_cannot_read() {
    let directory = scratch();
    let output_path = directory.path().join("flash.bin");
    let output = read_replaying(
        "nrf52840-emulated.toml",
        "samba",
        "emulator-nano33ble-read",
        &["--output", path_text(&output_path), "--json"],
    );
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    let document = document(&output);
    assert_eq!(document["errors"][0]["kind"], "read-not-supported");
    assert_eq!(document["errors"][0]["range"], Value::Null);
    assert_eq!(document["errors"][0]["chip"], "nrf52840");
    assert!(!output_path.exists());
    assert!(names(directory.path()).is_empty());
}

#[test]
fn read_checks_its_arguments() {
    let directory = scratch();
    let output_path = directory.path().join("flash.bin");
    let output_text = path_text(&output_path);
    let board = boards("samd21-emulated.toml");
    let base = [
        "read",
        "--board",
        path_text(&board),
        "--output",
        output_text,
    ];
    let with = |extra: &[&str]| {
        let mut arguments = base.to_vec();
        arguments.extend_from_slice(extra);
        run(&arguments)
    };
    // The parser refuses these with the input exit code: a partition and an address, an address
    // without a size, a size without an address, no output.
    for extra in [
        &["--partition", "a", "--address", "0", "--size", "1"][..],
        &["--address", "0"][..],
        &["--size", "1"][..],
    ] {
        let output = with(extra);
        assert_eq!(
            output.status.code(),
            Some(1),
            "{extra:?}: {}",
            text(&output.stderr)
        );
    }
    let output = run(&["read", "--board", path_text(&board)]);
    assert_eq!(output.status.code(), Some(1));
    // A value that is not a quantity is an input failure that names the option.
    let output = with(&["--address", "banana", "--size", "1"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        text(&output.stderr).contains("bad --address"),
        "{}",
        text(&output.stderr)
    );
    let output = with(&["--address", "0", "--size", "1 Qux"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        text(&output.stderr).contains("bad --size"),
        "{}",
        text(&output.stderr)
    );
    assert!(names(directory.path()).is_empty());
}

#[test]
fn read_keeps_the_file_when_the_board_does_not_reset() {
    let directory = scratch();
    let output_path = directory.path().join("range.bin");
    // The recording without the write that resets the board: the reset fails after a whole read.
    let recorded_text =
        fs::read_to_string(recorded("samba", "emulator-samd21-read.transcript")).unwrap();
    let reset = recorded_text.trim_end().rfind('\n').unwrap() + 1;
    assert!(recorded_text[reset..].starts_with("> 57"));
    let transcript = directory.path().join("no-reset.transcript");
    fs::write(&transcript, &recorded_text[..reset]).unwrap();
    let board = boards("samd21-emulated.toml");
    let arguments = [
        "read",
        "--board",
        path_text(&board),
        "--replay",
        path_text(&transcript),
        "--address",
        "0x1fc0",
        "--size",
        "0x100",
        "--output",
        path_text(&output_path),
    ];
    let output = run(&arguments);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        fs::read(&output_path).unwrap(),
        expected_bytes("samba", "emulator-samd21-read")
    );
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("warning: the board did not leave its bootloader"),
        "{stderr}"
    );
    assert!(stderr.contains("press its reset button"), "{stderr}");
    let mut json_arguments = arguments.to_vec();
    json_arguments.extend(["--json", "--force"]);
    let output = run(&json_arguments);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let report = &document(&output)["report"];
    assert_eq!(report["warnings"][0]["kind"], "reset-failed");
    assert!(
        report["warnings"][0]["message"]
            .as_str()
            .unwrap()
            .contains("press its reset button")
    );
    assert_eq!(
        names(directory.path()),
        ["no-reset.transcript", "range.bin"]
    );
}

#[test]
fn read_refuses_a_directory_and_a_dangling_link_before_the_device_is_touched() {
    let directory = scratch();
    let folder = directory.path().join("folder");
    fs::create_dir(&folder).unwrap();
    // The transcript does not exist: the refusal comes before it is opened.
    for force in [false, true] {
        let mut extra = vec!["--output", path_text(&folder)];
        if force {
            extra.push("--force");
        }
        let output = read_replaying("samd21-emulated.toml", "samba", "missing", &extra);
        assert_eq!(output.status.code(), Some(1));
        assert!(
            text(&output.stderr).contains("is a directory"),
            "{}",
            text(&output.stderr)
        );
    }
    #[cfg(unix)]
    {
        let link = directory.path().join("dangling.bin");
        std::os::unix::fs::symlink(directory.path().join("nowhere"), &link).unwrap();
        let output = read_replaying(
            "samd21-emulated.toml",
            "samba",
            "missing",
            &["--output", path_text(&link)],
        );
        assert_eq!(output.status.code(), Some(1));
        assert!(
            text(&output.stderr).contains("pass --force"),
            "{}",
            text(&output.stderr)
        );
        // With --force the link is replaced by the file.
        let output = read_replaying(
            "samd21-emulated.toml",
            "samba",
            "emulator-samd21-read",
            &[
                "--address",
                "0x1fc0",
                "--size",
                "0x100",
                "--output",
                path_text(&link),
                "--force",
            ],
        );
        assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
        assert!(
            !fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read(&link).unwrap(),
            expected_bytes("samba", "emulator-samd21-read")
        );
    }
}

#[test]
fn read_refuses_a_chip_without_a_read_command_before_connecting() {
    // The transcript is empty: any byte sent to the device would diverge from it, and the
    // manifest already tells.
    let directory = scratch();
    let output_path = directory.path().join("flash.bin");
    let transcript = directory.path().join("empty.transcript");
    fs::write(&transcript, "").unwrap();
    let board = boards("nrf52840-emulated.toml");
    let output = run(&[
        "read",
        "--board",
        path_text(&board),
        "--replay",
        path_text(&transcript),
        "--output",
        path_text(&output_path),
    ]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("the bootloader of the nrf52840 has no command that reads the flash"),
        "{stderr}"
    );
    assert_eq!(names(directory.path()), ["empty.transcript"]);
}
