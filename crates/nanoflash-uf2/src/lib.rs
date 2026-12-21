//! The UF2 file format: an encoder and a decoder for the blocks of a file, and the table of the
//! families of chips, the information file of a UF2 bootloader and the traits of its drive.
//!
//! A UF2 bootloader shows a USB drive. A file of 512-byte blocks that a user copies to it is
//! written to flash, and the board restarts. This crate does not depend on a backend: a UF2
//! bootloader reboots after the last block of one file, so UF2 is an image format and a copy
//! step, not a sequence of erase, write and verify commands.
//!
//! This crate is a part of nanoflash. Use it through the crate `nanoflash` with the feature `uf2`,
//! which re-exports it as `nanoflash::uf2`.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod block;
mod error;
mod family;
mod information;
mod volume;

pub use block::{
    BLOCK_SIZE, Decoded, DecodedSegment, PAYLOAD_SIZE, Segment, decode, encode, families, is_uf2,
};
pub use error::Uf2Error;
pub use family::{Addressing, Family, family_for_chip, family_for_identifier};
pub use information::{BootloaderInformation, INFORMATION_FILE, INFORMATION_LIMIT};
pub use volume::{Volume, VolumeProvider};

#[cfg(test)]
extern crate std;

#[cfg(test)]
mod tests;
