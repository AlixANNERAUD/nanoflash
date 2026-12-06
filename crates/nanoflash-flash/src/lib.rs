//! The flash orchestration of nanoflash: choosing the board a device is, preparing and checking
//! its images, then connecting, erasing, writing, verifying and resetting through the backend of
//! its protocol.
//!
//! This crate is a part of nanoflash. Use it through the crate `nanoflash`, which re-exports its
//! modules as `nanoflash::flash` and `nanoflash::backend` (feature `flash`), and `MemorySource` as
//! `nanoflash::testing::MemorySource` (features `flash` and `testing`).
//!
//! The enum `Backends` dispatches to the backends of the protocols, so this crate sits above the
//! backend crates.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod backend;
pub mod flash;
mod memory_source;

pub use memory_source::MemorySource;

#[cfg(test)]
extern crate std;
