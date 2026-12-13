// Requests, states and values from the USB-IF "Device Firmware Upgrade 1.1" specification and from
// STMicroelectronics' application notes AN3156 and AN2606, and from observing dfu-util
// (GPL-2.0-or-later) and dfu-core; behaviour references only, no code is taken from any of them.

//! The USB DFU backend: DFU 1.1 and DfuSe, the extension of STMicroelectronics that the system
//! bootloader of the STM32 chips speaks.
//!
//! The engine is a set of small asynchronous functions over the traits `UsbDevice` and
//! `UsbProvider` of `nanoflash-layout`. Every wait on the device has a bound, and every answer of
//! a device is checked: none of them can make the engine panic.
//!
//! This crate is a part of nanoflash. Use it through the crate `nanoflash` with the feature
//! `dfu`, which re-exports it as `nanoflash::dfu`.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod backend;
mod descriptor;
mod fetch;
mod layout;
// The backend uses the requests from the next commits. TODO(B9): remove this allow.
#[allow(dead_code)]
mod request;

pub use backend::{AlternateSelector, DfuBackend, DfuOptions};
pub use descriptor::{
    Alternate, DFU_CLASS, DFU_SUBCLASS, DescriptorError, DfuInterface, Functional,
    MAXIMUM_ALTERNATES, MAXIMUM_INTERFACES, PROTOCOL_DFU_MODE, PROTOCOL_RUNTIME, VERSION_DFUSE,
    first_language, parse_configuration, parse_string, total_length,
};

pub use layout::{
    Attributes, LayoutError, MAXIMUM_REGIONS, MAXIMUM_RUNS, MemoryLayout, MemoryRegion, Page, Run,
    parse_memory_layout,
};

#[cfg(test)]
extern crate std;
