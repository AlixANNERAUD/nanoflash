//! The `nanoflash` command.

#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    nanoflash_cli::main_with(std::env::args_os().skip(1).collect())
}
