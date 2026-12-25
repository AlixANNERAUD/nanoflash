//! The FLIP v1 backend: the DFU bootloader protocol of Atmel AVR USB bridges such as the
//! ATmega16U2.
//!
//! The host reads the configuration descriptor with `GET_DESCRIPTOR`, finds the FLIP interface
//! (class `fe`, subclass `01`, protocol `02` of the Arduino bootloader or `00` of the Atmel
//! bootloader), selects it and brings the device to `dfuIDLE`. The requests come from
//! `nanoflash-dfu::request`. Only the ATmega16U2 (`03EB:2FEF`) is supported for now.
//!
//! This crate is a part of nanoflash. Use it through the crate `nanoflash` with the feature
//! `flip`, which re-exports it as `nanoflash::flip`.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod backend;
mod command;
mod interface;

pub use backend::FlipBackend;

/// The size of the application region of the ATmega16U2, which a FLIP chip erase erases.
#[doc(hidden)]
pub const APPLICATION_SIZE: u64 = 12 * 1024;
pub(crate) const FLASH_SIZE: u64 = 16 * 1024;
pub(crate) const PAGE_SIZE: u64 = 128;
pub(crate) const PAGE_BYTES: usize = 128;

pub(crate) fn device_error(message: alloc::string::String) -> nanoflash_backend::error::Error {
    nanoflash_backend::error::Error::Flip {
        message,
        class: nanoflash_backend::error::ErrorClass::Device,
    }
}

pub(crate) fn input_error(message: alloc::string::String) -> nanoflash_backend::error::Error {
    nanoflash_backend::error::Error::Flip {
        message,
        class: nanoflash_backend::error::ErrorClass::Input,
    }
}

pub(crate) fn map_error(error: nanoflash_backend::error::Error) -> nanoflash_backend::error::Error {
    match error {
        nanoflash_backend::error::Error::Dfu { message, class } => {
            nanoflash_backend::error::Error::Flip { message, class }
        }
        other => other,
    }
}
