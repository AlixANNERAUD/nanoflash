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
mod interface;

pub use backend::FlipBackend;

pub(crate) fn device_error(message: alloc::string::String) -> nanoflash_backend::error::Error {
    nanoflash_backend::error::Error::Flip {
        message,
        class: nanoflash_backend::error::ErrorClass::Device,
    }
}
