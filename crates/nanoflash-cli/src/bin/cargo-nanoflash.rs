//! The `cargo nanoflash` command: the `nanoflash` command, installed under the name Cargo looks
//! for to run a subcommand.
//!
//! Cargo runs `cargo-nanoflash nanoflash <arguments>`: it passes the name of the subcommand as
//! the first argument. A direct run, `cargo-nanoflash <arguments>`, works as well.

#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::process::ExitCode;

/// `arguments` without the name of the subcommand, when it is the first one.
fn without_subcommand_name(mut arguments: Vec<OsString>) -> Vec<OsString> {
    if arguments
        .first()
        .is_some_and(|argument| argument == "nanoflash")
    {
        arguments.remove(0);
    }
    arguments
}

fn main() -> ExitCode {
    nanoflash_cli::main_with(without_subcommand_name(
        std::env::args_os().skip(1).collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(texts: &[&str]) -> Vec<OsString> {
        texts.iter().map(OsString::from).collect()
    }

    #[test]
    fn drops_the_name_cargo_passes() {
        assert_eq!(
            without_subcommand_name(arguments(&["nanoflash", "flash", "--json"])),
            arguments(&["flash", "--json"])
        );
    }

    #[test]
    fn keeps_the_other_arguments() {
        assert_eq!(
            without_subcommand_name(arguments(&["flash", "nanoflash"])),
            arguments(&["flash", "nanoflash"])
        );
        assert_eq!(without_subcommand_name(arguments(&[])), arguments(&[]));
    }

    #[test]
    fn drops_the_name_once() {
        assert_eq!(
            without_subcommand_name(arguments(&["nanoflash", "nanoflash"])),
            arguments(&["nanoflash"])
        );
    }
}
