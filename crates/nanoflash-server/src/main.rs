//! `nanoflash-server`: a hardware test server.
//!
//! The server runs on the machine the boards are plugged into. It takes a firmware image over
//! HTTP, runs it on one board with `nanoflash run`, and keeps the output and the result for the
//! client to read.
//! The guide describes it in "Run a hardware test server".

#![forbid(unsafe_code)]

mod api;
mod authentication;
mod configuration;
mod connection;
mod job;
mod output;
mod problem;
mod run;
mod server;
mod state;
mod store;
#[cfg(test)]
mod testing;
mod worker;

use getargs_derive::{GetArgs, Subcommand};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

/// A hardware test server: it runs firmware images that it gets over HTTP on its boards, with nanoflash run.
#[derive(Debug, GetArgs)]
#[command(name = "nanoflash-server", version)]
struct Arguments {
    /// The configuration file (TOML).
    #[arg(long, value_name = "FILE")]
    configuration: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Read a token from standard input and print its SHA-256 digest, for the token-sha256 field of a [[client]].
    HashToken,
    /// Print the OpenAPI document of the interface (JSON) on standard output.
    Openapi,
}

fn main() -> ExitCode {
    let arguments = match Arguments::from_args_os() {
        Ok(arguments) => arguments,
        Err(error) if error.is_help() || error.is_version() => {
            println!("{error}");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("error: {}", error.with_usage(Arguments::USAGE));
            return ExitCode::FAILURE;
        }
    };
    match (arguments.command, arguments.configuration) {
        (Some(Command::HashToken), _) => hash_token(),
        (Some(Command::Openapi), _) => openapi(),
        (None, Some(path)) => serve(&path),
        (None, None) => {
            eprintln!(
                "error: pass --configuration <FILE> to serve, or the command hash-token\n\n{}",
                Arguments::USAGE
            );
            ExitCode::FAILURE
        }
    }
}

/// Print the document that `GET /openapi.json` serves, as indented JSON. The file `openapi.json`
/// of the crate is this output.
fn openapi() -> ExitCode {
    let document = match api::document().and_then(|document| {
        serde_json::to_string_pretty(&document)
            .map_err(|error| format!("cannot write the OpenAPI document: {error}"))
    }) {
        Ok(document) => document,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    };
    let mut stdout = io::stdout().lock();
    match writeln!(stdout, "{document}").and_then(|()| stdout.flush()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

fn hash_token() -> ExitCode {
    let mut input = Vec::new();
    if let Err(error) = io::stdin().lock().read_to_end(&mut input) {
        eprintln!("error: cannot read standard input: {error}");
        return ExitCode::FAILURE;
    }
    let Some(token) = authentication::token_of_input(&input) else {
        eprintln!("error: standard input has no token");
        return ExitCode::FAILURE;
    };
    if token.iter().any(u8::is_ascii_whitespace) {
        eprintln!("error: the token contains white space, which a Bearer header cannot carry");
        return ExitCode::FAILURE;
    }
    // The caller reads the token from a `Bearer` header, which carries visible ASCII only. A token
    // with another byte has a digest that no request matches.
    if let Some(byte) = token.iter().find(|byte| !(0x21..=0x7E).contains(*byte)) {
        eprintln!(
            "error: the token contains the byte 0x{byte:02X}, which a Bearer header cannot carry (a token has the bytes 0x21 to 0x7E only)"
        );
        return ExitCode::FAILURE;
    }
    let digest = authentication::format_digest(&authentication::digest(token));
    let mut stdout = io::stdout().lock();
    match writeln!(stdout, "{digest}").and_then(|()| stdout.flush()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

fn serve(path: &std::path::Path) -> ExitCode {
    let configuration = match configuration::load(path) {
        Ok(configuration) => configuration,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    };
    if configuration.clients.is_empty() {
        eprintln!("warning: the configuration has no [[client]]: the server refuses every request");
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("error: cannot start the runtime: {error}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(server::serve(configuration)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
