//! `nanoflash-server`: a hardware test server.
//!
//! The server runs on the machine the boards are plugged into. It takes a firmware image over
//! HTTP, runs it on one board with `nanoflash run`, and streams the output and the result back.
//! The guide describes it in "Run a hardware test server".

#![forbid(unsafe_code)]

mod api;
mod authentication;
mod configuration;
mod connection;
mod job;
// The run and its output are used by the worker of a later change.
#[allow(dead_code)]
mod output;
mod problem;
mod queue;
#[allow(dead_code)]
mod run;
mod server;
mod state;
#[cfg(test)]
mod testing;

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
