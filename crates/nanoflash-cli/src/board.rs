//! The board of a command: the manifest argument (`--board`, or `--manifest` for `layout check`),
//! else the board of the Cargo package.
//!
//! The package is the one that Cargo names in its variables (`cargo run` sets them for its
//! runner), else the nearest `Cargo.toml` from the working directory upwards. The first
//! `Cargo.toml` found decides: one without the metadata names no board, even when a `Cargo.toml`
//! above it has the metadata.

use crate::output::Failure;
use nanoflash::cargo::{package_manifest, read_board};
use std::path::{Path, PathBuf};

/// What a command needs to know about the board: the manifest, and which board of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardChoice {
    /// The board manifest.
    pub manifest: PathBuf,
    /// The board of the manifest to use, when one is named.
    pub board_identifier: Option<String>,
}

/// Why the package names no board.
enum Missing {
    /// No `Cargo.toml` was found.
    NoCargoToml,
    /// The `Cargo.toml` has no `[package.metadata.nanoflash]`.
    NoMetadata(PathBuf),
}

impl Missing {
    /// `option` is the name of the option that gives the manifest to the command.
    fn failure(&self, option: &str) -> Failure {
        let advice = match self {
            Missing::NoCargoToml => "name it in the Cargo.toml of the firmware".to_string(),
            Missing::NoMetadata(path) => format!("add to {}", path.display()),
        };
        Failure::Input(format!(
            "no board: pass {option} <MANIFEST>, or {advice}: [package.metadata.nanoflash] board = \"boards/board.toml\""
        ))
    }
}

/// The result of looking for a board.
enum Lookup {
    Found(BoardChoice),
    Missing(Missing),
}

/// The board of the command: `board`, else the board of the Cargo package. `board_identifier`
/// replaces the one of the metadata. `option` is the name of the option of the command that gives
/// `board`; the message of a missing board names it.
pub fn choose(
    option: &str,
    board: Option<&Path>,
    board_identifier: Option<&str>,
) -> Result<BoardChoice, Failure> {
    match lookup(board, board_identifier)? {
        Lookup::Found(choice) => Ok(choice),
        Lookup::Missing(missing) => Err(missing.failure(option)),
    }
}

/// As [`choose`], for a command that works without a board (`monitor`). Only a missing board is
/// accepted: a `board_identifier` with no board to apply to is refused.
pub fn choose_optional(
    option: &str,
    board: Option<&Path>,
    board_identifier: Option<&str>,
) -> Result<Option<BoardChoice>, Failure> {
    match lookup(board, board_identifier)? {
        Lookup::Found(choice) => Ok(Some(choice)),
        Lookup::Missing(missing) if board_identifier.is_some() => Err(missing.failure(option)),
        Lookup::Missing(_) => Ok(None),
    }
}

fn lookup(board: Option<&Path>, board_identifier: Option<&str>) -> Result<Lookup, Failure> {
    if let Some(board) = board {
        return Ok(Lookup::Found(BoardChoice {
            manifest: board.to_path_buf(),
            board_identifier: board_identifier.map(String::from),
        }));
    }
    let directory = std::env::current_dir()
        .map_err(|error| Failure::Input(format!("cannot read the working directory: {error}")))?;
    from_package(package_manifest(&directory), board_identifier)
}

/// The board that the `Cargo.toml` at `found` names, if there is one.
fn from_package(found: Option<PathBuf>, board_identifier: Option<&str>) -> Result<Lookup, Failure> {
    let Some(cargo_toml) = found else {
        return Ok(Lookup::Missing(Missing::NoCargoToml));
    };
    let board = read_board(&cargo_toml).map_err(|error| Failure::Input(error.to_string()))?;
    Ok(match board {
        Some(board) => Lookup::Found(BoardChoice {
            manifest: board.board,
            board_identifier: board_identifier
                .map(String::from)
                .or(board.board_identifier),
        }),
        None => Lookup::Missing(Missing::NoMetadata(cargo_toml)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure_of(lookup: Result<Lookup, Failure>) -> String {
        match lookup {
            Ok(Lookup::Missing(missing)) => missing.failure("--board").human(),
            _ => panic!("the lookup finds no board"),
        }
    }

    #[test]
    fn no_manifest_found_message() {
        assert_eq!(
            failure_of(from_package(None, None)),
            "error: no board: pass --board <MANIFEST>, or name it in the Cargo.toml of the firmware: [package.metadata.nanoflash] board = \"boards/board.toml\"\n"
        );
    }

    #[test]
    fn an_explicit_board_is_not_looked_up() {
        let choice = choose("--board", Some(Path::new("boards/b.toml")), Some("x")).unwrap();
        assert_eq!(
            choice,
            BoardChoice {
                manifest: PathBuf::from("boards/b.toml"),
                board_identifier: Some("x".to_string()),
            }
        );
        let choice = choose_optional("--board", Some(Path::new("b.toml")), None).unwrap();
        assert_eq!(choice.unwrap().board_identifier, None);
    }
}
