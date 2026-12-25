//! End-to-end tests of the `nanoflash` command for an ATmega16U2 over FLIP, against USB
//! transcripts recorded on a Mega 2560 Rev3.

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

fn repository(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

fn transcript(name: &str) -> PathBuf {
    repository("crates/nanoflash/tests/transcripts/flip").join(name)
}

fn scratch() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

const MANIFEST: &str = r#"[[board]]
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

/// The board fixture, layout and deterministic 300-byte image of the transcripts.
fn board(directory: &Path) -> PathBuf {
    fs::copy(
        repository("crates/nanoflash/tests/layouts/atmega16u2-flip.toml"),
        directory.join("layout.toml"),
    )
    .unwrap();
    fs::copy(
        repository("crates/nanoflash/tests/images/atmega16u2-application.bin"),
        directory.join("application.bin"),
    )
    .unwrap();
    let manifest = directory.join("board.toml");
    fs::write(&manifest, MANIFEST).unwrap();
    manifest
}

fn replaying(command: &str, name: &str, directory: &Path, extra: &[&str]) -> Output {
    let manifest = board(directory);
    let transcript = transcript(name);
    let mut arguments = vec![command, "--board", path_text(&manifest)];
    arguments.extend(["--replay", path_text(&transcript)]);
    arguments.extend_from_slice(extra);
    run(&arguments)
}

fn detect(extra: &[&str], name: &str) -> Output {
    let transcript = transcript(name);
    let mut arguments = vec!["detect", "--replay", path_text(&transcript)];
    arguments.extend_from_slice(extra);
    run(&arguments)
}

#[test]
fn flash_replays_a_flip_transcript() {
    let directory = scratch();
    let output = replaying("flash", "atmega16u2-flash.txt", directory.path(), &[]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "flashed mega2560-usb-bridge (atmega16u2, 16 KiB)\n  0x0  application  300 B\nverified\n"
    );
}

#[test]
fn flash_replays_a_flip_transcript_with_json() {
    let directory = scratch();
    let output = replaying(
        "flash",
        "atmega16u2-flash.txt",
        directory.path(),
        &["--json"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["ok"], true);
    assert_eq!(document["report"]["board"], "mega2560-usb-bridge");
    assert_eq!(document["report"]["verified"], true);
    assert_eq!(document["report"]["chip"]["protocol"], "flip");
    assert_eq!(document["report"]["chip"]["chip"], "atmega16u2");
    assert_eq!(document["report"]["chip"]["flash_size"], 16 * 1024);
    assert!(
        document["report"]["warnings"]
            .as_array()
            .is_some_and(Vec::is_empty)
    );
}

#[test]
fn read_replays_a_flip_transcript() {
    let directory = scratch();
    let file = directory.path().join("read.bin");
    let extra = [
        "--partition",
        "application",
        "--output",
        path_text(&file),
        "--json",
    ];
    let output = replaying("read", "atmega16u2-read.txt", directory.path(), &extra);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["ok"], true);
    assert_eq!(document["report"]["partition"], "application");
    assert_eq!(document["report"]["offset"], 0);
    assert_eq!(document["report"]["size"], 12 * 1024);
    assert_eq!(document["report"]["chip"]["protocol"], "flip");
    let bytes = fs::read(&file).unwrap();
    let image = fs::read(repository(
        "crates/nanoflash/tests/images/atmega16u2-application.bin",
    ))
    .unwrap();
    assert_eq!(bytes.len(), 12 * 1024);
    assert_eq!(&bytes[..image.len()], image.as_slice());
    assert!(bytes[image.len()..].iter().all(|byte| *byte == 0xff));
}

#[test]
fn detect_replays_a_flip_transcript() {
    for extra in [&["--protocol", "flip"][..], &[][..]] {
        let output = detect(extra, "atmega16u2-detect.txt");
        assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
        assert_eq!(
            text(&output.stdout),
            "protocol flip\nchip atmega16u2\nflash 16 KiB\nwritable to 0x3000\nusb 03eb:2fef\n"
        );
    }
}

#[test]
fn a_flip_session_is_recorded_as_it_replays() {
    let directory = scratch();
    let recorded = directory.path().join("recorded.txt");
    let extra = ["--record", path_text(&recorded)];
    let output = replaying("flash", "atmega16u2-flash.txt", directory.path(), &extra);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let strip = |text: String| -> String {
        text.lines()
            .filter(|line| !line.starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let original = fs::read_to_string(transcript("atmega16u2-flash.txt")).unwrap();
    assert_eq!(
        strip(fs::read_to_string(&recorded).unwrap()),
        strip(original)
    );
}

#[test]
fn a_flip_board_has_no_serial_port() {
    let directory = scratch();
    let manifest = board(directory.path());
    let board = ["--board", path_text(&manifest)];
    for (refused, expected) in [
        (&["--port", "/dev/ttyUSB0"][..], "--usb-device"),
        (
            &["--baud-rate", "115200"][..],
            "protocol dfu, picoboot or flip",
        ),
    ] {
        let output = run(&[&["flash"], &board[..], refused].concat());
        let stderr = text(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert!(stderr.contains(expected), "{stderr}");
    }
    let output = directory.path().join("read.bin");
    let output_file = path_text(&output);
    for (refused, expected) in [
        (&["--port", "/dev/ttyUSB0"][..], "--usb-device"),
        (
            &["--baud-rate", "115200"][..],
            "protocol dfu, picoboot or flip",
        ),
        (&["--no-stub"][..], "protocol dfu, picoboot or flip"),
    ] {
        let output = run(&[&["read"], &board[..], refused, &["--output", output_file]].concat());
        let stderr = text(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert!(stderr.contains(expected), "{stderr}");
    }
}

#[test]
fn a_flip_board_cannot_run_an_application() {
    let directory = scratch();
    let manifest = board(directory.path());
    let image = directory.path().join("application.bin");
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
    assert!(stderr.contains("dfu, picoboot or flip"), "{stderr}");
}

#[test]
fn the_usb_device_is_for_a_usb_board() {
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
        "03eb:2fef",
    ]);
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("protocol dfu, picoboot or flip"),
        "{stderr}"
    );
}

#[test]
fn a_mixed_manifest_asks_for_the_board_identifier() {
    let directory = scratch();
    let manifest = directory.path().join("board.toml");
    fs::write(
        &manifest,
        format!(
            "{MANIFEST}\n[[board]]\nidentifier = \"uno\"\nprotocol = \"stk500v1\"\nchip = \"atmega328p\"\n[[board.image]]\noffset = 0\npath = \"application.bin\"\n"
        ),
    )
    .unwrap();
    fs::copy(
        repository("crates/nanoflash/tests/layouts/atmega16u2-flip.toml"),
        directory.path().join("layout.toml"),
    )
    .unwrap();
    fs::copy(
        repository("crates/nanoflash/tests/images/atmega16u2-application.bin"),
        directory.path().join("application.bin"),
    )
    .unwrap();
    let output = run(&["flash", "--board", path_text(&manifest)]);
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("protocol dfu, picoboot or flip"),
        "{stderr}"
    );
    assert!(stderr.contains("mega2560-usb-bridge"), "{stderr}");
    assert!(stderr.contains("\"uno\""), "{stderr}");
}

#[test]
fn a_usb_transcript_is_not_read_as_a_serial_one_for_flip() {
    let transcript = transcript("atmega16u2-detect.txt");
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
    assert!(stderr.contains("picoboot or flip"), "{stderr}");
}
