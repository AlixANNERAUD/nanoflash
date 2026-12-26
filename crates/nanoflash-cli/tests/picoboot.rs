//! End-to-end tests of the `nanoflash` command for a board with the protocol `picoboot`, over the
//! USB transcripts that the PICOBOOT simulator made. No board is involved: the transcripts were
//! not recorded on hardware.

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
    repository("crates/nanoflash/tests/transcripts/picoboot").join(name)
}

fn scratch() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

/// The example board of the Pico 2, with the firmware of 300 bytes that the transcripts hold.
fn board(directory: &Path) -> PathBuf {
    for name in [
        "raspberry-pi-pico-2.toml",
        "raspberry-pi-pico-2.layout.toml",
    ] {
        let source = repository("examples/picoboot-boards").join(name);
        fs::copy(source, directory.join(name)).unwrap();
    }
    fs::copy(
        repository("crates/nanoflash/tests/images/rp2350-application.bin"),
        directory.join("firmware.bin"),
    )
    .unwrap();
    directory.join("raspberry-pi-pico-2.toml")
}

/// Runs `command` for the example board with `extra`, replaying the transcript `name`.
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
fn the_example_boards_are_valid() {
    let directory = scratch();
    board(directory.path());
    for name in ["raspberry-pi-pico.toml", "raspberry-pi-pico.layout.toml"] {
        let source = repository("examples/picoboot-boards").join(name);
        fs::copy(source, directory.path().join(name)).unwrap();
    }
    for name in ["raspberry-pi-pico-2.toml", "raspberry-pi-pico.toml"] {
        let manifest = directory.path().join(name);
        let output = run(&["layout", "check", "--manifest", path_text(&manifest)]);
        assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    }
}

#[test]
fn flash_replays_a_picoboot_transcript() {
    let directory = scratch();
    let output = replaying("flash", "rp2350-flash.txt", directory.path(), &[]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "flashed raspberry-pi-pico-2 (rp2350, unknown flash size)\n  0x0  application  300 B\nverified\n"
    );
}

#[test]
fn flash_replays_a_picoboot_transcript_with_json() {
    let directory = scratch();
    let output = replaying("flash", "rp2350-flash.txt", directory.path(), &["--json"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["ok"], true);
    assert_eq!(document["report"]["verified"], true);
    assert_eq!(document["report"]["chip"]["protocol"], "picoboot");
    assert_eq!(document["report"]["chip"]["flash_size"], Value::Null);
}

#[test]
fn a_refused_write_fails_with_the_exit_code_of_a_device() {
    let directory = scratch();
    let name = "rp2350-write-refused.txt";
    let output = replaying("flash", name, directory.path(), &[]);
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("PICOBOOT_NOT_PERMITTED"), "{stderr}");
}

#[test]
fn a_picoboot_session_is_recorded_as_it_replays() {
    let directory = scratch();
    let recorded = directory.path().join("recorded.txt");
    let extra = ["--record", path_text(&recorded)];
    let output = replaying("flash", "rp2350-flash.txt", directory.path(), &extra);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let events = |path: &Path| -> Vec<String> {
        fs::read_to_string(path)
            .unwrap()
            .lines()
            .filter(|line| !line.starts_with('#'))
            .map(String::from)
            .collect()
    };
    assert_eq!(events(&recorded), events(&transcript("rp2350-flash.txt")));
}

#[test]
fn read_replays_a_picoboot_transcript() {
    let directory = scratch();
    let file = directory.path().join("flash.bin");
    let range = ["--address", "0", "--size", "0x200"];
    let extra = [&range[..], &["--output", path_text(&file)]].concat();
    let output = replaying("read", "rp2350-read.txt", directory.path(), &extra);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(fs::read(&file).unwrap(), [0xff; 0x200]);
}

#[test]
fn detect_replays_a_picoboot_transcript() {
    // A USB transcript needs no --protocol: the identity of the device tells it.
    for extra in [&["--protocol", "picoboot"][..], &[][..]] {
        let output = detect(extra, "rp2350-detect.txt");
        assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
        assert_eq!(
            text(&output.stdout),
            "protocol picoboot\nchip rp2350\nflash unknown\nwritable to 0x1000000\nusb 2e8a:000f\n"
        );
    }
}

#[test]
fn detect_tells_an_rp2040() {
    let output = detect(&["--protocol", "picoboot"], "rp2040-detect.txt");
    let stderr = text(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("found an RP2040, revision B2"), "{stderr}");
    assert_eq!(
        text(&output.stdout),
        "protocol picoboot\nchip rp2040\nflash unknown\nwritable to 0x1000000\nusb 2e8a:0003\n"
    );
}

#[test]
fn an_rp2040_board_is_flashed_from_its_manifest() {
    let manifest = repository("crates/nanoflash/tests/boards/rp2040-picoboot.json");
    let output = run(&[
        "flash",
        "--board",
        path_text(&manifest),
        "--replay",
        path_text(&transcript("rp2040-flash.txt")),
    ]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "flashed pico (rp2040, unknown flash size)\n  0x0  application  300 B\nverified\n"
    );
}

#[test]
fn a_picoboot_board_has_no_serial_port() {
    let directory = scratch();
    let manifest = board(directory.path());
    let board = ["--board", path_text(&manifest)];
    for refused in [&["--port", "/dev/ttyACM0"][..], &["--baud-rate", "115200"]] {
        let output = run(&[&["flash"], &board[..], refused].concat());
        let stderr = text(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert!(
            stderr.contains("protocol dfu, picoboot or flip"),
            "{stderr}"
        );
    }
    let image = directory.path().join("firmware.bin");
    let output = run(&[&["run", path_text(&image), "--no-monitor"], &board[..]].concat());
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("`run` does not work"), "{stderr}");
}
