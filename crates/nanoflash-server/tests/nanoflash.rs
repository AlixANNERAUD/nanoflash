//! The server with the real `nanoflash` command, in replay mode.
//!
//! This test program is also the command of the server. With `NANOFLASH_SERVER_TEST_TRANSCRIPT`
//! in its environment, it runs `nanoflash`, with `--replay <transcript>` instead of the
//! `--port <port>` that the server gives: the transcript replaces the board. The server gets the
//! variable from the test and passes it to its command.

use std::ffi::OsString;
use std::process::ExitCode;

const TRANSCRIPT: &str = "NANOFLASH_SERVER_TEST_TRANSCRIPT";

fn main() -> ExitCode {
    if let Some(transcript) = std::env::var_os(TRANSCRIPT) {
        return nanoflash(transcript);
    }
    #[cfg(unix)]
    test::run_all();
    ExitCode::SUCCESS
}

/// Run `nanoflash` with the arguments of this program, with the transcript as the port.
fn nanoflash(transcript: OsString) -> ExitCode {
    let mut arguments = Vec::new();
    let mut given = std::env::args_os().skip(1);
    while let Some(argument) = given.next() {
        if argument == "--port" {
            given.next();
            arguments.push(OsString::from("--replay"));
            arguments.push(transcript.clone());
        } else {
            arguments.push(argument);
        }
    }
    nanoflash_cli::main_with(arguments)
}

#[cfg(unix)]
mod common;

#[cfg(unix)]
mod test {
    use super::TRANSCRIPT;
    use crate::common::*;
    use hyper::StatusCode;
    use serde_json::Value;
    use std::path::Path;

    pub fn run_all() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(texts_reach_nanoflash());
        println!("test texts_reach_nanoflash ... ok");
        runtime.block_on(records_match_the_schema());
        println!("test records_match_the_schema ... ok");
        reports_and_errors_match_the_schema();
        println!("test reports_and_errors_match_the_schema ... ok");
        runtime.block_on(input_reaches_the_transcript());
        println!("test input_reaches_the_transcript ... ok");
    }

    fn workspace(path: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(path)
    }

    /// A server whose command is this program, in replay mode with `transcript`, and one target.
    fn launch(transcript: &Path) -> Server {
        let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let configuration = format!(
            "listen = \"127.0.0.1:0\"
command = {:?}
state-directory = \"state\"

[[target]]
name = \"nano33ble\"
manifest = {:?}
port = \"/dev/null\"

[[client]]
name = \"test\"
token-sha256 = \"{}\"
targets = [\"*\"]
",
            std::env::current_exe().unwrap().display().to_string(),
            workspace("nanoflash/tests/boards/nano33ble.toml")
                .display()
                .to_string(),
            hash(TOKEN),
        );
        let path = directory.path().join("server.toml");
        std::fs::write(&path, configuration).unwrap();
        let mut command = server_command(&path);
        command.env(TRANSCRIPT, transcript);
        Server::launch(directory, command)
    }

    fn transcript(name: &str) -> std::path::PathBuf {
        workspace("nanoflash-cli/tests/transcripts").join(name)
    }

    /// A line that a client sends with `POST /runs/{identifier}/input` reaches the console of the
    /// real command, which sends it to the board: the transcript expects `ping` and answers
    /// `pong`. The run passes at the last line of the transcript, so the command ends on its own,
    /// with the standard input of the server open.
    async fn input_reaches_the_transcript() {
        use http_body_util::BodyExt;
        let server = launch(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/transcripts/input-nano33ble.transcript"),
        );
        let image = std::fs::read(workspace("nanoflash/tests/images/application.elf")).unwrap();
        let (status, _, run) = server
            .create("nano33ble", "?until=all%20tests%20passed&timeout=5s", image)
            .await;
        assert_eq!(status, StatusCode::CREATED, "{run}");
        let identifier = run["identifier"].as_str().unwrap();

        // Read the output until the firmware says that it is ready, then send the line.
        let path = format!("/runs/{identifier}/output?follow=true");
        let (response, _connection) = server.send("GET", &path, Some(TOKEN), "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let mut body = response.into_body();
        let mut text = String::new();
        let mut sent = false;
        loop {
            let frame = tokio::time::timeout(std::time::Duration::from_secs(20), body.frame())
                .await
                .expect("the output stalled");
            let Some(frame) = frame else { break };
            if let Some(data) = frame.unwrap().data_ref() {
                text.push_str(&String::from_utf8_lossy(data));
            }
            if !sent
                && text
                    .lines()
                    .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                    .any(|record| record["line"] == "ready")
            {
                let path = format!("/runs/{identifier}/input");
                let (status, _, body) = server.call("POST", &path, Some(TOKEN), "ping\n").await;
                assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
                sent = true;
            }
        }
        assert!(sent, "the firmware never said ready: {text}");
        let records = records(StatusCode::OK, &text);
        let result = records
            .iter()
            .find(|record| record["event"] == "result")
            .unwrap_or_else(|| panic!("no result: {records:?}"));
        assert_eq!(result["result"], "passed", "{records:?}");
        assert!(
            records.iter().any(|record| record["line"] == "pong"),
            "{records:?}"
        );
        let last = records.last().unwrap();
        assert_eq!(last["record"], "server-result", "{records:?}");
        assert_eq!(last["exit-code"], 0, "{records:?}");
    }

    /// The real command reads `--until` and `--fail-on` with option-like texts after `=`, and
    /// its result record reaches the client before the `server-result` record.
    async fn texts_reach_nanoflash() {
        let server = launch(&transcript("run-tests-passed.transcript"));
        let image = std::fs::read(workspace("nanoflash/tests/images/application.elf")).unwrap();

        let records = run_image(
            &server,
            "?until=all%20tests%20passed&fail-on=--x&timeout=5s",
            &image,
        )
        .await;
        let result = records
            .iter()
            .find(|record| record["event"] == "result")
            .unwrap_or_else(|| panic!("no result: {records:?}"));
        assert_eq!(result["result"], "passed", "{records:?}");
        assert_eq!(
            records.last().unwrap(),
            &serde_json::json!({"record": "server-result", "exit-code": 0, "timed-out-by-server": false, "stopped-by": null})
        );

        // A text that starts with '-' is a text: "-READY" never appears, so the run times out.
        let records = run_image(&server, "?until=-READY&fail-on=--json&timeout=1s", &image).await;
        let result = records
            .iter()
            .find(|record| record["event"] == "result")
            .unwrap_or_else(|| panic!("no result: {records:?}"));
        assert_eq!(result["result"], "timed-out", "{records:?}");
        assert_eq!(records.last().unwrap()["exit-code"], 5, "{records:?}");
    }

    /// Every line of the streams of the real command follows the schema of
    /// `schemas/stream-records.schema.json`, and each record schema accepts at least one line.
    ///
    /// The server runs `nanoflash run` on each transcript of a run: its streams have the
    /// records of `nanoflash` and the `server-log` and `server-result` records of the server.
    /// The `defmt` records need the ELF file of a firmware with a defmt table, and no
    /// transcript of a run has one: `nanoflash monitor --json`, which writes the same records,
    /// runs on the transcripts of the monitor.
    async fn records_match_the_schema() {
        let mut lines = schema::Lines::new();
        let image = std::fs::read(workspace("nanoflash/tests/images/application.elf")).unwrap();
        let mut transcripts: Vec<_> = std::fs::read_dir(transcript(""))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with("run-") && name.ends_with(".transcript"))
            .collect();
        transcripts.sort();
        assert!(!transcripts.is_empty());
        for name in &transcripts {
            let server = launch(&transcript(name));
            let records = run_image(
                &server,
                "?until=all%20tests%20passed&fail-on=panicked&timeout=3s",
                &image,
            )
            .await;
            for record in &records {
                lines
                    .check(record)
                    .unwrap_or_else(|message| panic!("{name}: {message}"));
            }
            assert_eq!(records.last().unwrap()["record"], "server-result", "{name}");
        }

        // A frame without content is malformed, and a line without an end is incomplete.
        let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let malformed = directory.path().join("monitor-malformed.transcript");
        std::fs::write(
            &malformed,
            "! identity 2341:805a\n! signals dtr=1 rts=0\n< \"boot\\r\\n\"\n< ff 00 00\n< \"after\\r\\n\"\n< \"tail\"\n",
        )
        .unwrap();
        let defmt_elf = workspace("nanoflash-cli/tests/images/defmt.elf");
        let defmt_elf = defmt_elf.to_str().unwrap();
        for (transcript, extra) in [
            (
                transcript("monitor-defmt.transcript"),
                vec!["--elf", defmt_elf],
            ),
            (malformed, vec!["--elf", defmt_elf]),
        ] {
            for record in monitor(&transcript, &extra) {
                lines
                    .check(&record)
                    .unwrap_or_else(|message| panic!("{}: {message}", transcript.display()));
            }
        }

        // The records of a script of `--expect`: one that sends bytes and passes, and one whose
        // step does not finish.
        let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let passing = directory.path().join("passing.script");
        std::fs::write(
            &passing,
            "quiet 100ms\nanswer 'login: ' send \"root\\r\" timeout 5s\nexpect 'Welcome' timeout 1s\n",
        )
        .unwrap();
        let stopped = directory.path().join("stopped.script");
        std::fs::write(&stopped, "expect 'boot'\nexpect 'never'\n").unwrap();
        for (name, script, code) in [
            ("expect-slow-boot.transcript", &passing, 0),
            ("expect-short.transcript", &stopped, 5),
        ] {
            let transcript = transcript(name);
            let records =
                monitor_ending(&transcript, &["--expect", script.to_str().unwrap()], code);
            for record in &records {
                lines
                    .check(record)
                    .unwrap_or_else(|message| panic!("{name}: {message}"));
            }
        }

        let missing = lines.missing();
        assert!(
            missing.is_empty(),
            "no test produces these records: {missing:?}"
        );
        let missing = lines.missing_members();
        assert!(
            missing.is_empty(),
            "no test produces these members: {missing:?}"
        );
    }

    /// The `report` of a flash and the objects of an error follow the schema. The records
    /// `flashed` and `error` hold the same values as the documents of `nanoflash flash --json`,
    /// and the fixtures of `flash` have more warnings and more kinds of error than the
    /// transcripts of a run. This program is the command.
    fn reports_and_errors_match_the_schema() {
        let schemas = schema::Schemas::load();
        let report = schemas.named("FlashReport");
        let error = schemas.named("ErrorObject");
        let boards = workspace("nanoflash/tests/boards");
        let espressif = workspace("nanoflash/tests/transcripts/espressif");
        let samba = workspace("nanoflash/tests/transcripts/samba");
        let (mut reports, mut errors, mut kinds) = (0, 0, std::collections::BTreeSet::new());
        let cases = [
            (
                "esp32-s3-usb.toml",
                espressif.join("flash-esp32s3-usb.transcript"),
            ),
            (
                "esp32-s3-detect.json",
                espressif.join("flash-esp32s3-usb.transcript"),
            ),
            (
                "mkr-wifi-1010.toml",
                samba.join("flash-mkrwifi1010.transcript"),
            ),
            (
                "esp32-s3-usb.toml",
                espressif.join("flash-md5-mismatch.transcript"),
            ),
            (
                "esp32-s3-usb.toml",
                espressif.join("flash-disconnect.transcript"),
            ),
            (
                "esp32-s3-usb.toml",
                espressif.join("flash-no-sync.transcript"),
            ),
            (
                "esp32-s3-usb.toml",
                espressif.join("flash-too-small.transcript"),
            ),
            (
                "esp32-s3-usb.toml",
                espressif.join("connect-secure-download.transcript"),
            ),
            (
                "esp32-s3-usb.toml",
                espressif.join("connect-wrong-boot-mode.transcript"),
            ),
        ];
        for (board, transcript) in cases {
            let output = nanoflash(
                &transcript,
                &[
                    "flash".as_ref(),
                    "--board".as_ref(),
                    boards.join(board).as_os_str(),
                    "--replay".as_ref(),
                    transcript.as_os_str(),
                    "--json".as_ref(),
                    "--progress".as_ref(),
                    "quiet".as_ref(),
                ],
            );
            let label = format!("{board} {}", transcript.display());
            let document: Value = serde_json::from_slice(&output.stdout)
                .unwrap_or_else(|failure| panic!("{label}: {failure}"));
            if document["ok"] == true {
                schema::check(&report, &document["report"])
                    .unwrap_or_else(|message| panic!("{label}: {message}"));
                for warning in document["report"]["warnings"].as_array().unwrap() {
                    kinds.insert(warning["kind"].as_str().unwrap().to_string());
                }
                reports += 1;
            } else {
                for item in document["errors"].as_array().unwrap() {
                    schema::check(&error, item)
                        .unwrap_or_else(|message| panic!("{label}: {item}: {message}"));
                    kinds.insert(item["kind"].as_str().unwrap().to_string());
                    errors += 1;
                }
            }
        }
        assert!(
            reports >= 3 && errors >= 5,
            "{reports} reports, {errors} errors"
        );
        for kind in [
            "erases-to-end",
            "partitions-grew",
            "verification-failed",
            "no-sync",
        ] {
            assert!(
                kinds.contains(kind),
                "no fixture produces {kind}: {kinds:?}"
            );
        }
    }

    /// Run this program as `nanoflash` with `arguments`.
    fn nanoflash(transcript: &Path, arguments: &[&std::ffi::OsStr]) -> std::process::Output {
        std::process::Command::new(std::env::current_exe().unwrap())
            .env(TRANSCRIPT, transcript)
            .args(arguments)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    }

    /// The records of `nanoflash monitor --json` on `transcript`. This program is the command.
    fn monitor(transcript: &Path, extra: &[&str]) -> Vec<Value> {
        monitor_ending(transcript, extra, 0)
    }

    /// The records of `nanoflash monitor --json` on `transcript`, which must end with `code`.
    fn monitor_ending(transcript: &Path, extra: &[&str], code: i32) -> Vec<Value> {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .env(TRANSCRIPT, transcript)
            .args(["monitor", "--replay"])
            .arg(transcript)
            .args(extra)
            .arg("--json")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(code),
            "{}: {}",
            transcript.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    async fn run_image(server: &Server, query: &str, image: &[u8]) -> Vec<Value> {
        let (status, _, run) = server.create("nano33ble", query, image.to_vec()).await;
        assert_eq!(status, StatusCode::CREATED, "{run}");
        let (status, records) = server
            .output(run["identifier"].as_str().unwrap(), "?follow=true")
            .await;
        assert_eq!(status, StatusCode::OK, "{records:?}");
        records
    }
}
