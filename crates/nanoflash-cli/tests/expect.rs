//! Tests of `--expect`: scripted sessions that run against replayed transcripts.
//!
//! A replayed monitor counts time in reads that return no data, 20 ms each, so the quiet times
//! and the time limits of these scripts are short and the tests are exact.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn transcript(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/transcripts")
        .join(name)
}

/// Writes `script` in a new directory and returns the directory and the path of the file.
fn script(contents: &str) -> (tempfile::TempDir, PathBuf) {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let path = directory.path().join("session.script");
    std::fs::write(&path, contents).unwrap();
    (directory, path)
}

/// Runs `nanoflash monitor --replay <transcript> --expect <script> <extra>`.
fn monitor(transcript_name: &str, script_text: &str, extra: &[&str]) -> Output {
    let (directory, path) = script(script_text);
    let output = Command::new(env!("CARGO_BIN_EXE_nanoflash"))
        .env("TMPDIR", directory.path())
        .env_remove("CARGO_MANIFEST_DIR")
        .env_remove("CARGO_MANIFEST_PATH")
        .args(["monitor", "--replay"])
        .arg(transcript(transcript_name))
        .arg("--expect")
        .arg(&path)
        .args(extra)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("the nanoflash binary runs");
    drop(directory);
    output
}

fn last_note(output: &Output) -> String {
    text(&output.stderr)
        .lines()
        .last()
        .unwrap_or_default()
        .to_string()
}

const LOGIN: &str = "quiet 100ms\n\
    answer 'login: ' send \"root\\r\" timeout 5s\n\
    expect 'Welcome' timeout 1s\n";

#[test]
fn a_slow_device_is_answered_once_after_its_last_prompt() {
    // The transcript holds one write. A replay fails when the script writes anything else, or
    // writes at another place, so the answer to the first prompt would fail the test.
    let output = monitor("expect-slow-boot.transcript", LOGIN, &[]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "login: [    1.0] starting services\r\n[    2.0] services ready\r\nlogin: Welcome\r\n"
    );
    let stderr = text(&output.stderr);
    assert!(stderr.contains("sent 5 bytes"), "{stderr}");
    assert_eq!(last_note(&output), "result: passed, the script finished");
}

#[test]
fn a_prompt_that_the_device_prints_twice_is_answered_once() {
    let output = monitor("expect-prompt-twice.transcript", LOGIN, &[]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "login: login: Welcome\r\n");
}

#[test]
fn a_stale_prompt_is_not_answered_and_the_step_times_out() {
    let output = monitor(
        "expect-stale-prompt.transcript",
        "quiet 100ms\nanswer 'login: ' send \"root\\r\" timeout 200ms\n",
        &[],
    );
    assert_eq!(output.status.code(), Some(5), "{}", text(&output.stderr));
    assert_eq!(
        last_note(&output),
        "result: timed-out, step 1 of 1 (line 2, answer \"login: \") did not finish within 200 ms; the text received since the last match was \"login: starting\\r\\n\""
    );
    assert!(!text(&output.stderr).contains("sent"));
}

#[test]
fn a_replay_that_ends_in_a_step_is_a_timeout() {
    let output = monitor("expect-short.transcript", "expect 'never'\n", &[]);
    assert_eq!(output.status.code(), Some(5), "{}", text(&output.stderr));
    assert_eq!(
        last_note(&output),
        "result: timed-out, the replay ended during step 1 of 1 (line 1, expect \"never\"); the text received since the last match was \"boot\\r\\n\""
    );
}

#[test]
fn a_replay_that_ends_when_an_answer_is_due_names_that_step() {
    let output = monitor(
        "expect-short.transcript",
        "quiet 10ms\nanswer 'boot' send \"x\"\nexpect 'never'\n",
        &[],
    );
    assert_eq!(output.status.code(), Some(5), "{}", text(&output.stderr));
    let note = last_note(&output);
    assert!(
        note.starts_with(
            "result: timed-out, the replay ended during step 1 of 2 (line 2, answer \"boot\")"
        ),
        "{note}"
    );
}

#[test]
fn a_fail_on_text_ends_the_script_with_exit_code_4() {
    let output = monitor(
        "expect-fail.transcript",
        "expect 'never' timeout 5s\n",
        &["--fail-on", "panic"],
    );
    assert_eq!(output.status.code(), Some(4), "{}", text(&output.stderr));
    assert_eq!(last_note(&output), "result: failed, found \"panic\"");
}

#[test]
fn the_time_limit_of_the_run_ends_an_unfinished_script() {
    let output = monitor(
        "expect-silent.transcript",
        "timeout 1h\nexpect 'never'\n",
        &["--timeout", "100ms"],
    );
    assert_eq!(output.status.code(), Some(5), "{}", text(&output.stderr));
    let note = last_note(&output);
    assert!(
        note.starts_with("result: timed-out, the time limit of 100 ms passed during step 1 of 1"),
        "{note}"
    );
}

#[test]
fn json_lines_tell_how_many_bytes_the_script_sent_and_never_which() {
    let output = monitor("expect-slow-boot.transcript", LOGIN, &["--json"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    let values: Vec<Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let sent: Vec<&Value> = values
        .iter()
        .filter(|value| value["event"] == "sent")
        .collect();
    assert_eq!(sent.len(), 1, "{stdout}");
    assert_eq!(sent[0]["bytes"], 5);
    assert_eq!(sent[0]["step"], 1);
    assert!(sent[0].get("data").is_none() && !sent[0].to_string().contains("root"));
    let last = values.last().unwrap();
    assert_eq!(last["event"], "result");
    assert_eq!(last["result"], "passed");
}

#[test]
fn json_result_of_a_stopped_script_names_the_step() {
    let output = monitor(
        "expect-short.transcript",
        "expect 'boot'\nexpect 'never'\n",
        &["--json"],
    );
    assert_eq!(output.status.code(), Some(5), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    let last: Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(last["result"], "timed-out");
    assert_eq!(last["step"], 2);
    assert_eq!(last["steps"], 2);
    assert_eq!(last["line_number"], 2);
    assert_eq!(last["pattern"], "never");
    assert_eq!(last["cause"], "replay-end");
    assert_eq!(last["received"], "\r\n");
}

#[test]
fn a_script_with_an_error_is_refused_before_the_device_is_touched() {
    let output = monitor("expect-short.transcript", "expect 'a'\nfly 'b'\n", &[]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("line 2: unknown keyword \"fly\""),
        "{stderr}"
    );
    assert!(output.stdout.is_empty());
}

#[test]
fn a_missing_script_file_is_refused() {
    let output = Command::new(env!("CARGO_BIN_EXE_nanoflash"))
        .args(["monitor", "--replay"])
        .arg(transcript("expect-short.transcript"))
        .args(["--expect", "does-not-exist.script"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("--expect: cannot read does-not-exist.script"));
}

#[test]
fn expect_cannot_be_used_with_until_or_raw() {
    for other in [["--until", "x"].as_slice(), ["--raw"].as_slice()] {
        let output = monitor("expect-short.transcript", "expect 'a'\n", other);
        assert_ne!(output.status.code(), Some(0));
        assert!(
            text(&output.stderr).contains("expect"),
            "{}",
            text(&output.stderr)
        );
        assert!(output.stdout.is_empty());
    }
}

/// Runs `nanoflash run` on the Nano 33 BLE fixture: it flashes, then runs the script.
fn run(script_text: &str, extra: &[&str]) -> Output {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let (directory, path) = script(script_text);
    let output = Command::new(env!("CARGO_BIN_EXE_nanoflash"))
        .env("TMPDIR", directory.path())
        .env_remove("CARGO_MANIFEST_DIR")
        .env_remove("CARGO_MANIFEST_PATH")
        .arg("run")
        .arg(root.join("../nanoflash/tests/images/application.elf"))
        .arg("--board")
        .arg(root.join("../nanoflash/tests/boards/nano33ble.toml"))
        .arg("--replay")
        .arg(transcript("run-nano33ble.transcript"))
        .args(["--progress", "quiet", "--expect"])
        .arg(&path)
        .args(extra)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("the nanoflash binary runs");
    drop(directory);
    output
}

#[test]
fn run_flashes_then_runs_the_script() {
    let output = run("expect 'hello from the sketch'\n", &[]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(text(&output.stdout).ends_with("hello from the sketch\r\n"));
    assert_eq!(last_note(&output), "result: passed, the script finished");
}

#[test]
fn run_ends_with_exit_code_5_when_the_script_does_not_finish() {
    let output = run("expect 'all tests passed'\n", &[]);
    assert_eq!(output.status.code(), Some(5), "{}", text(&output.stderr));
}

#[test]
fn run_refuses_expect_with_no_monitor() {
    let output = run("expect 'a'\n", &["--no-monitor"]);
    assert_ne!(output.status.code(), Some(0));
    assert!(
        text(&output.stderr).contains("--expect"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn run_refuses_expect_with_remote() {
    let (directory, path) = script("expect 'a'\n");
    let output = Command::new(env!("CARGO_BIN_EXE_nanoflash"))
        .args([
            "run",
            "firmware.elf",
            "--remote",
            "http://localhost:1",
            "--expect",
        ])
        .arg(&path)
        .output()
        .unwrap();
    drop(directory);
    assert_ne!(output.status.code(), Some(0));
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("--remote") && stderr.contains("--expect"),
        "{stderr}"
    );
}
