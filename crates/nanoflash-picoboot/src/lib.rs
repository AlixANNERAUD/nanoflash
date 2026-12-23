// Commands, values and sequences from the "USB PICOBOOT interface" section of the RP2350 datasheet
// and from observing the boot ROM sources of pico-bootrom-rp2350 and picotool (BSD-3-Clause);
// behaviour references only, no code is taken from them.

//! The PICOBOOT backend: the USB interface of the boot ROM of the RP2350 in BOOTSEL mode.
//!
//! The host sends a command of 32 bytes on a bulk OUT endpoint, then the data of the command in
//! its direction, then a packet without data in the other direction ends it. The engine is a set
//! of small asynchronous functions over the trait `UsbDevice` of `nanoflash-layout`. Every
//! transfer has a timeout and a bounded length, and every answer of a device is checked: none of
//! them can make the engine panic.
//!
//! The RP2040 also has PICOBOOT, with other commands to start the application. This backend
//! refuses it: write an RP2040 through its UF2 drive.
//!
//! This crate is a part of nanoflash. Use it through the crate `nanoflash` with the feature
//! `picoboot`, which re-exports it as `nanoflash::picoboot`.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod backend;
mod command;
mod interface;
mod link;

pub use backend::{FLASH_BASE, MAXIMUM_FLASH, PicobootBackend, SECTOR};

/// An error of the device, with the text of the engine.
pub(crate) fn device_error(message: alloc::string::String) -> nanoflash_backend::error::Error {
    nanoflash_backend::error::Error::Picoboot {
        message,
        class: nanoflash_backend::error::ErrorClass::Device,
    }
}
pub use interface::{PICOBOOT_CLASS, PICOBOOT_PROTOCOL, PICOBOOT_SUBCLASS};
