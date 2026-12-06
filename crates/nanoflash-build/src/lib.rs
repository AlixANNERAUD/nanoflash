//! The helpers of nanoflash for the `build.rs` of a firmware: the board of a Cargo package, and the
//! constants and linker scripts of a layout file.
//!
//! This crate is a part of nanoflash. Use it through the crate `nanoflash`, which re-exports its
//! modules as `nanoflash::cargo` (feature `cargo`) and `nanoflash::build` (feature `build`).

#![forbid(unsafe_code)]

extern crate alloc;

#[cfg(feature = "build")]
pub mod build;
pub mod cargo;
