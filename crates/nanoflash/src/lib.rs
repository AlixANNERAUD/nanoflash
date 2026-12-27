//! Lay out flash and write firmware to microcontroller boards of any vendor, through one API.
//!
//! One layout file per board gives the flash size and the named partitions with a role;
//! nanoflash computes the offsets, checks alignment, overlap and size, and reports the headroom
//! of every partition.
//!
//! The modules are in separate crates (`nanoflash-layout`, `nanoflash-backend`, one crate per
//! backend and per transport, ...). This crate re-exports each of them at its path, and each
//! feature of this crate adds the crates it needs. Depend on this crate only.

#![no_std]
#![forbid(unsafe_code)]

#[cfg(feature = "stm32-serial")]
#[doc(inline)]
pub use nanoflash_stm32_serial as stm32_serial;
#[cfg(feature = "testing")]
pub mod testing;

#[cfg(feature = "avr")]
#[doc(inline)]
pub use nanoflash_avr as avr;
#[cfg(feature = "flash")]
#[doc(inline)]
pub use nanoflash_backend::error;
#[cfg(feature = "flash")]
pub use nanoflash_backend::{Error, ErrorClass};
#[cfg(feature = "build")]
#[doc(inline)]
pub use nanoflash_build::build;
#[cfg(feature = "cargo")]
#[doc(inline)]
pub use nanoflash_build::cargo;
#[cfg(feature = "dfu")]
#[doc(inline)]
pub use nanoflash_dfu as dfu;
#[cfg(feature = "espressif")]
#[doc(inline)]
pub use nanoflash_espressif as espressif;
#[cfg(feature = "flash")]
#[doc(inline)]
pub use nanoflash_flash::{backend, flash};
#[cfg(feature = "flip")]
#[doc(inline)]
pub use nanoflash_flip as flip;
#[cfg(any(
    feature = "table-espressif",
    feature = "table-mbr",
    feature = "table-linker"
))]
#[doc(inline)]
pub use nanoflash_layout::table;
#[doc(inline)]
pub use nanoflash_layout::{layout, manifest, quantity, transport};
#[cfg(feature = "native")]
#[doc(inline)]
pub use nanoflash_native as native;
#[cfg(feature = "native-usb")]
#[doc(inline)]
pub use nanoflash_native_usb as native_usb;
#[cfg(feature = "picoboot")]
#[doc(inline)]
pub use nanoflash_picoboot as picoboot;
#[cfg(feature = "samba")]
#[doc(inline)]
pub use nanoflash_samba as samba;
#[cfg(feature = "session")]
#[doc(inline)]
pub use nanoflash_session as session;
#[cfg(feature = "uf2")]
#[doc(inline)]
pub use nanoflash_uf2 as uf2;
#[cfg(feature = "web")]
#[doc(inline)]
pub use nanoflash_web_serial as web;
#[cfg(feature = "web-usb")]
#[doc(inline)]
pub use nanoflash_web_usb as web_usb;
