// Commands and answers from AN3155, and the device identifiers, the pages and the registers of each
// chip from AN2606 and the reference manuals of STMicroelectronics. stm32flash (GPL-2.0-or-later)
// and stm32loader (GPL-3.0) are behaviour references only: no code is taken from them.

//! The backend of the serial bootloader in the ROM of an STM32 (AN3155), on the USART pins of the
//! chip.
//!
//! The chip starts this bootloader when its pin BOOT0 is high during a reset. A serial adapter
//! has no standard way to set BOOT0 and to reset the chip: the user does it, or the board
//! connects DTR and RTS to them and its manifest has a `custom` reset.
//!
//! Nobody has tested this backend on a real board: the tests use a simulator.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod backend;
mod chip;
mod command;

pub use backend::{FLASH_BASE, Stm32SerialBackend, Stm32SerialOptions};
pub use chip::{CHIPS, Chip, Page};

use alloc::string::String;

use nanoflash_backend::error::{Error, ErrorClass};

/// An error of the board, the port or the cable.
fn device_error(message: String) -> Error {
    Error::Stm32Serial {
        message,
        class: ErrorClass::Device,
    }
}

/// An error of the manifest, the layout or the images.
fn input_error(message: String) -> Error {
    Error::Stm32Serial {
        message,
        class: ErrorClass::Input,
    }
}
