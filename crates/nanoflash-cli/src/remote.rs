//! `nanoflash run --remote`: runs an image on a board of a hardware test server.
//!
//! The command sends the image to the server with `POST <address>/targets/<name>/run`. The
//! server flashes a board, watches it and streams one JSON record per line. The command prints
//! the records as `nanoflash run` prints what it sees on a local board, and it exits with the
//! exit code that the last record, `server-result`, holds. `GET <address>/targets` lists the
//! targets of the server.
//!
//! Every request has the header `Authorization: Bearer <token>`. The token comes from the
//! environment variable `NANOFLASH_TOKEN`. A command-line argument would show the token to every
//! user of the machine.
//!
//! The functions of this module take the HTTP client and the sleep as parameters, so that the
//! tests need no socket and no wait. The tests of the command with a fake server are in
//! `tests/remote.rs`.

// `main_with` calls `command`. The wiring is a separate step.
#![allow(dead_code)]

mod client;
