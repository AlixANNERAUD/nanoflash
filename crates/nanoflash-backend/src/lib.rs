//! The backend interface of nanoflash: the `Backend` trait, its progress events and options, the
//! errors of connecting to a board and writing it, and the 1200-baud touch that the SAM-BA and
//! AVR109 backends share.
//!
//! This crate is a part of nanoflash. Use it through the crate `nanoflash`, which re-exports its
//! modules as `nanoflash::backend` and `nanoflash::error` (feature `flash`).

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod backend;
pub mod error;
pub mod protocol;
#[cfg(feature = "touch")]
pub mod touch;

pub use error::{Error, ErrorClass};
