// Commands, values and sequences from the "USB PICOBOOT interface" section of the RP2350 datasheet
// and from observing the boot ROM sources of pico-bootrom-rp2040, pico-bootrom-rp2350 and picotool
// (BSD-3-Clause); behaviour references only, no code is taken from them.

//! The PICOBOOT backend: the USB interface of the boot ROM of the RP2040 and of the RP2350 in
//! BOOTSEL mode.
//!
//! The host sends a command of 32 bytes on a bulk OUT endpoint, then the data of the command in
//! its direction, then a packet without data in the other direction ends it. The engine is a set
//! of small asynchronous functions over the trait `UsbDevice` of `nanoflash-layout`. Every
//! transfer has a timeout and a bounded length, and every answer of a device is checked: none of
//! them can make the engine panic.
//!
//! The version of the boot ROM tells the chip. The RP2040 starts the application with `REBOOT`,
//! and the RP2350 with `REBOOT2`. The RP2040 has no `GET_INFO`, and it does not tell that an erase
//! failed: the engine reads the flash back after each erase of this chip.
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
