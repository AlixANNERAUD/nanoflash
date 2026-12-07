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
    }

    fn workspace(path: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(path)
    }

    /// The real command reads `--until` and `--fail-on` with option-like texts after `=`, and
    /// its result record reaches the client before the `server-result` record.
    async fn texts_reach_nanoflash() {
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
        let transcript = workspace("nanoflash-cli/tests/transcripts/run-tests-passed.transcript");
        let mut command = server_command(&path);
        command.env(TRANSCRIPT, &transcript);
        let server = Server::launch(directory, command);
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
            &serde_json::json!({"record": "server-result", "exit-code": 0, "timed-out-by-server": false})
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

    async fn run_image(server: &Server, query: &str, image: &[u8]) -> Vec<Value> {
        let path = format!("/targets/nano33ble/run{query}");
        let (status, _, body) = server
            .call("POST", &path, Some(TOKEN), image.to_vec())
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}
