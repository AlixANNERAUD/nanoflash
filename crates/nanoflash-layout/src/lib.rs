//! The layout files, board manifests, partition table writers and serial transport interface of
//! nanoflash.
//!
//! This crate is a part of nanoflash. Use it through the crate `nanoflash`, which re-exports its
//! modules at the same paths (`nanoflash::layout`, `nanoflash::manifest`, ...).
//!
//! The serial transport interface is in this crate because a board manifest holds its types: the
//! USB device filters and the durations of a reset sequence.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod layout;
pub mod manifest;
pub mod quantity;
#[cfg(any(
    feature = "table-espressif",
    feature = "table-mbr",
    feature = "table-linker"
))]
pub mod table;
pub mod transport;

#[cfg(test)]
extern crate std;
