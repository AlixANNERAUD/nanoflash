//! End-to-end tests of the `nanoflash` command for an STM32F103 on its serial bootloader, against
//! the transcripts of `crates/nanoflash/tests/transcripts/stm32-serial`. They come from the
//! simulator, not from a board.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

fn tests(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../nanoflash/tests")
        .join(path)
}

/// Runs `command` against a transcript.
fn replaying(command: &str, transcript: &str, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nanoflash"))
        .arg(command)
        .arg("--replay")
        .arg(tests("transcripts/stm32-serial").join(transcript))
        .args(extra)
        .output()
        .expect("the nanoflash binary runs")
}

/// Like [`replaying`], for the board of the tests.
fn replaying_board(command: &str, transcript: &str, extra: &[&str]) -> Output {
    let board = tests("boards/stm32f103-serial.json");
    let mut arguments = vec!["--board", board.to_str().expect("UTF-8 path")];
    arguments.extend(extra);
    replaying(command, transcript, &arguments)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn detect_names_the_chip_and_the_board_stays() {
    let protocol = ["--protocol", "stm32-serial"];
    let output = replaying("detect", "stm32f103-detect.txt", &protocol);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    let expected = "protocol stm32-serial\nchip stm32f103\nflash 128 KiB\nusb none\n";
    assert!(stdout.starts_with(expected), "{stdout}");
    let stderr = text(&output.stderr);
    assert!(stderr.contains("stays in its bootloader"), "{stderr}");
}

#[test]
fn flash_replays_a_blue_pill() {
    let output = replaying_board("flash", "stm32f103-flash.txt", &["--json"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let report = &report["report"];
    assert_eq!(report["board"], "blue-pill");
    assert_eq!(report["chip"]["protocol"], "stm32-serial");
    assert_eq!(report["verified"], true);
}

#[test]
fn read_writes_the_partition_to_a_file() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let file = directory.path().join("storage.bin");
    let output = replaying_board(
        "read",
        "stm32f103-read.txt",
        &["--partition", "storage", "--output", file.to_str().unwrap()],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(std::fs::read(file).unwrap(), [0xff; 0x1000]);
}

#[test]
fn a_read_protected_chip_is_an_error_of_the_device() {
    let output = replaying_board("flash", "stm32f103-read-protected.txt", &["--json"]);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let error = &report["errors"][0];
    assert_eq!(error["kind"], "stm32-serial");
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("read protection"), "{message}");
    assert_eq!(output.status.code(), Some(2), "{message}");
}

#[test]
fn a_usb_device_does_not_apply() {
    let board = tests("boards/stm32f103-serial.json");
    let output = Command::new(env!("CARGO_BIN_EXE_nanoflash"))
        .args(["flash", "--usb-device", "0483:df11", "--board"])
        .arg(board)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = text(&output.stderr);
    assert!(stderr.contains("dfu, picoboot or flip"), "{stderr}");
}
