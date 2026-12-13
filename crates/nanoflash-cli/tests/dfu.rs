//! End-to-end tests of the `nanoflash` command for a board with the protocol `dfu`, over the USB
//! transcripts that the DFU simulator made. No board is involved: the transcripts were not
//! recorded on hardware.

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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

fn transcript(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../nanoflash/tests/transcripts/dfu")
        .join(name)
}

fn example(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/dfu-boards")
        .join(name);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// The example board of the Black Pill with a firmware of 300 bytes, as the transcripts have it.
fn board(directory: &Path) -> PathBuf {
    let manifest = directory.join("board.toml");
    fs::write(&manifest, example("weact-black-pill-f411.toml")).unwrap();
    fs::write(
        directory.join("weact-black-pill-f411.layout.toml"),
        example("weact-black-pill-f411.layout.toml"),
    )
    .unwrap();
    let firmware: Vec<u8> = (0..300u32).map(|index| (index % 251) as u8).collect();
    fs::write(directory.join("firmware.bin"), firmware).unwrap();
    manifest
}

/// The command found no device. A host that lists its USB devices says which it found. A host
/// that cannot list them (a container without `/sys/bus/usb`) says so, and the command fails the
/// same way.
fn assert_no_device(output: &Output, message: &str) {
    assert!(!output.status.success(), "{message}");
    let listed = message.contains("0000:0001") && message.contains("USB devices found");
    let not_listed = message.contains("cannot list the USB devices");
    assert!(listed || not_listed, "{message}");
}

fn scratch() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

fn flash_replaying(name: &str, extra: &[&str]) -> Output {
    let directory = scratch();
    let manifest = board(directory.path());
    let transcript = transcript(name);
    let mut arguments = vec![
        "flash",
        "--board",
        path_text(&manifest),
        "--replay",
        path_text(&transcript),
    ];
    arguments.extend_from_slice(extra);
    run(&arguments)
}

#[test]
fn the_example_board_is_valid() {
    let directory = scratch();
    let manifest = board(directory.path());
    let output = run(&[
        "layout",
        "check",
        "--manifest",
        path_text(&manifest),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
}

#[test]
fn flash_replays_a_dfu_transcript() {
    let output = flash_replaying("stm32f411-flash.txt", &[]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "flashed weact-black-pill-f411 (stm32f411, 512 KiB)\n  0x0  application  300 B\nverified\n"
    );
}

#[test]
fn flash_replays_a_dfu_transcript_with_json() {
    let output = flash_replaying("stm32f411-flash.txt", &["--json"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["ok"], true);
    assert_eq!(document["report"]["board"], "weact-black-pill-f411");
    assert_eq!(document["report"]["verified"], true);
    assert_eq!(document["report"]["chip"]["protocol"], "dfu");
    assert_eq!(document["report"]["chip"]["flash_size"], 0x8_0000);
}

#[test]
fn flash_waits_for_a_busy_device() {
    let output = flash_replaying("stm32f411-busy.txt", &[]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
}

#[test]
fn a_stall_fails_the_flash_with_the_exit_code_of_a_device() {
    let output = flash_replaying("stm32f411-stall.txt", &["--json"]);
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stdout));
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["ok"], false);
    let message = document["errors"][0]["message"].as_str().unwrap();
    assert!(message.contains("stall"), "{message}");
}

#[test]
fn a_replay_that_diverges_from_the_transcript_fails() {
    // The detect session does not hold a flash.
    let output = flash_replaying("stm32f411-detect.txt", &[]);
    assert_ne!(output.status.code(), Some(0));
    assert!(!text(&output.stderr).is_empty());
}

#[test]
fn a_dfu_session_is_recorded_as_it_replays() {
    let directory = scratch();
    let recorded = directory.path().join("recorded.txt");
    let output = flash_replaying("stm32f411-flash.txt", &["--record", path_text(&recorded)]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let strip = |text: String| -> String {
        text.lines()
            .filter(|line| !line.starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let original = fs::read_to_string(transcript("stm32f411-flash.txt")).unwrap();
    assert_eq!(
        strip(fs::read_to_string(&recorded).unwrap()),
        strip(original)
    );
}

#[test]
fn a_device_that_is_not_there_gives_the_usb_devices_that_were_found() {
    let directory = scratch();
    let manifest = board(directory.path());
    let output = run(&[
        "flash",
        "--board",
        path_text(&manifest),
        "--usb-device",
        "0000:0001",
    ]);
    let stderr = text(&output.stderr);
    assert_no_device(&output, &stderr);
}

#[test]
fn a_dfu_board_has_no_serial_port() {
    let directory = scratch();
    let manifest = board(directory.path());
    let output = run(&[
        "flash",
        "--board",
        path_text(&manifest),
        "--port",
        "/dev/ttyUSB0",
    ]);
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("--usb-device"), "{stderr}");
}

#[test]
fn the_usb_device_is_for_a_dfu_board() {
    let directory = scratch();
    let manifest = directory.path().join("board.toml");
    fs::write(
        &manifest,
        "[[board]]\nidentifier = \"uno\"\nprotocol = \"stk500v1\"\nchip = \"atmega328p\"\n[[board.image]]\noffset = 0\npath = \"a.bin\"\n",
    )
    .unwrap();
    fs::write(directory.path().join("a.bin"), [1u8; 16]).unwrap();
    let output = run(&[
        "flash",
        "--board",
        path_text(&manifest),
        "--usb-device",
        "0483:df11",
    ]);
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("protocol dfu"), "{stderr}");
}

#[test]
fn a_dfu_board_cannot_run_an_application() {
    let directory = scratch();
    let manifest = board(directory.path());
    let image = directory.path().join("firmware.bin");
    let output = run(&[
        "run",
        path_text(&image),
        "--board",
        path_text(&manifest),
        "--no-monitor",
    ]);
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("`run` does not work"), "{stderr}");
    assert!(stderr.contains("dfu"), "{stderr}");
}

fn read_replaying(name: &str, directory: &Path, extra: &[&str]) -> Output {
    let manifest = board(directory);
    let transcript = transcript(name);
    let output = directory.join("flash.bin");
    let mut arguments = vec![
        "read",
        "--board",
        path_text(&manifest),
        "--address",
        "0",
        "--size",
        "0x1000",
        "--output",
        path_text(&output),
        "--replay",
        path_text(&transcript),
    ];
    arguments.extend_from_slice(extra);
    run(&arguments)
}

#[test]
fn read_replays_a_dfu_transcript() {
    let directory = scratch();
    let output = read_replaying("stm32f411-read.txt", directory.path(), &["--json"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["ok"], true);
    let bytes = fs::read(directory.path().join("flash.bin")).unwrap();
    assert_eq!(bytes.len(), 0x1000);
    assert!(bytes.iter().all(|byte| *byte == 0xff));
}

#[test]
fn a_read_protected_device_leaves_no_file_and_explains() {
    let directory = scratch();
    let output = read_replaying("stm32f411-read-protected.txt", directory.path(), &[]);
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("read protection"), "{stderr}");
    assert!(!directory.path().join("flash.bin").exists());
}

#[test]
fn a_dfu_board_has_no_serial_port_for_a_read() {
    let directory = scratch();
    let manifest = board(directory.path());
    let output = directory.path().join("flash.bin");
    let result = run(&[
        "read",
        "--board",
        path_text(&manifest),
        "--port",
        "/dev/ttyUSB0",
        "--output",
        path_text(&output),
    ]);
    let stderr = text(&result.stderr);
    assert_eq!(result.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("--usb-device"), "{stderr}");
}

#[test]
fn detect_replays_a_dfu_transcript() {
    let transcript = transcript("stm32f411-detect.txt");
    let output = run(&[
        "detect",
        "--protocol",
        "dfu",
        "--replay",
        path_text(&transcript),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(stdout.contains("protocol dfu"), "{stdout}");
    assert!(stdout.contains("chip stm32"), "{stdout}");
    assert!(stdout.contains("flash 512 KiB"), "{stdout}");
    assert!(stdout.contains("usb 0483:df11"), "{stdout}");
}

#[test]
fn detect_without_a_device_lists_the_usb_devices_that_were_found() {
    let output = run(&["detect", "--usb-device", "0000:0001", "--json"]);
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    let message = document["errors"][0]["message"].as_str().unwrap();
    assert_no_device(&output, message);
}

#[test]
fn detect_prints_no_secure_download_mode_for_dfu() {
    let transcript = transcript("stm32f411-detect.txt");
    let output = run(&["detect", "--replay", path_text(&transcript)]);
    // The transcript is a USB transcript: the command takes the USB path without --protocol.
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(stdout.contains("protocol dfu"), "{stdout}");
    assert!(!stdout.contains("secure download mode"), "{stdout}");
}

#[test]
fn a_dfu_board_in_the_dfu_mode_is_not_reset_by_detect() {
    let transcript = transcript("stm32f411-detect.txt");
    let output = run(&["detect", "--replay", path_text(&transcript)]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(
        !text(&output.stderr).contains("resetting"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn a_usb_transcript_is_not_read_as_a_serial_one() {
    let transcript = transcript("stm32f411-detect.txt");
    let output = run(&[
        "detect",
        "--protocol",
        "samba",
        "--replay",
        path_text(&transcript),
    ]);
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("is a USB transcript"), "{stderr}");
}

#[test]
fn a_flash_of_a_serial_board_refuses_a_usb_transcript() {
    let directory = scratch();
    let manifest = directory.path().join("board.toml");
    fs::write(
        &manifest,
        "[[board]]\nidentifier = \"uno\"\nprotocol = \"stk500v1\"\nchip = \"atmega328p\"\n[[board.image]]\noffset = 0\npath = \"a.bin\"\n",
    )
    .unwrap();
    fs::write(directory.path().join("a.bin"), [1u8; 16]).unwrap();
    let transcript = transcript("stm32f411-flash.txt");
    let output = run(&[
        "flash",
        "--board",
        path_text(&manifest),
        "--replay",
        path_text(&transcript),
    ]);
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("is a USB transcript"), "{stderr}");
}

#[test]
fn a_dfu_board_refuses_a_serial_transcript() {
    let directory = scratch();
    let manifest = board(directory.path());
    let serial = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../nanoflash/tests/transcripts/samba/recorded/emulator-samd21-read.transcript");
    let output = run(&[
        "flash",
        "--board",
        path_text(&manifest),
        "--replay",
        path_text(&serial),
    ]);
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("is a serial transcript"), "{stderr}");
}

/// A manifest with the board of the Black Pill and a serial board.
fn mixed_manifest(directory: &Path) -> PathBuf {
    let manifest = board(directory);
    let mut text = fs::read_to_string(&manifest).unwrap();
    text.push_str(
        "\n[[board]]\nidentifier = \"uno\"\nprotocol = \"stk500v1\"\nchip = \"atmega328p\"\n[[board.image]]\noffset = 0\npath = \"firmware.bin\"\n",
    );
    let mixed = directory.join("mixed.toml");
    fs::write(&mixed, text).unwrap();
    mixed
}

#[test]
fn a_manifest_with_a_dfu_board_and_a_serial_board_asks_for_the_board() {
    let directory = scratch();
    let manifest = mixed_manifest(directory.path());
    for extra in [&["--usb-device", "0483:df11"][..], &[][..]] {
        let mut arguments = vec!["flash", "--board", path_text(&manifest)];
        arguments.extend_from_slice(extra);
        let output = run(&arguments);
        let stderr = text(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert!(stderr.contains("--board-identifier"), "{stderr}");
        assert!(
            stderr.contains("\"weact-black-pill-f411\" (dfu)"),
            "{stderr}"
        );
        assert!(stderr.contains("\"uno\" (stk500v1)"), "{stderr}");
    }
}

#[test]
fn a_board_identifier_chooses_in_a_mixed_manifest() {
    let directory = scratch();
    let manifest = mixed_manifest(directory.path());
    let transcript = transcript("stm32f411-flash.txt");
    let output = run(&[
        "flash",
        "--board",
        path_text(&manifest),
        "--board-identifier",
        "weact-black-pill-f411",
        "--replay",
        path_text(&transcript),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
}

#[test]
fn the_baud_rate_does_not_apply_to_a_dfu_board() {
    let directory = scratch();
    let manifest = board(directory.path());
    let output = run(&[
        "flash",
        "--board",
        path_text(&manifest),
        "--baud-rate",
        "115200",
    ]);
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("--baud-rate"), "{stderr}");
    let file = directory.path().join("out.bin");
    let output = run(&[
        "read",
        "--board",
        path_text(&manifest),
        "--no-stub",
        "--output",
        path_text(&file),
    ]);
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("--no-stub"), "{stderr}");
}

#[test]
fn detect_with_the_protocol_dfu_refuses_a_serial_transcript() {
    let serial = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../nanoflash/tests/transcripts/samba/recorded/emulator-samd21-read.transcript");
    let output = run(&[
        "detect",
        "--protocol",
        "dfu",
        "--replay",
        path_text(&serial),
    ]);
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("is a serial transcript"), "{stderr}");
}
