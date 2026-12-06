//! Lay out flash and write firmware to microcontroller boards of any vendor, through one API.
//!
//! One layout file per board gives the flash size and the named partitions with a role;
//! nanoflash computes the offsets, checks alignment, overlap and size, and reports the headroom
//! of every partition.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

#[cfg(feature = "flash")]
pub mod backend;
#[cfg(feature = "flash")]
pub mod flash;
#[cfg(feature = "testing")]
pub mod testing;

#[cfg(any(
    feature = "table-espressif",
    feature = "table-mbr",
    feature = "table-linker"
))]
#[doc(inline)]
pub use nanoflash_layout::table;
#[doc(inline)]
pub use nanoflash_layout::{layout, manifest, quantity, transport};

#[cfg(feature = "build")]
#[doc(inline)]
pub use nanoflash_build::build;
#[cfg(feature = "cargo")]
#[doc(inline)]
pub use nanoflash_build::cargo;
#[cfg(feature = "native")]
#[doc(inline)]
pub use nanoflash_native as native;
#[cfg(feature = "samba")]
#[doc(inline)]
pub use nanoflash_samba as samba;
#[cfg(feature = "web")]
#[doc(inline)]
pub use nanoflash_web_serial as web;

#[cfg(feature = "avr")]
#[doc(inline)]
pub use nanoflash_avr as avr;
#[cfg(feature = "flash")]
#[doc(inline)]
pub use nanoflash_backend::error;
#[cfg(feature = "flash")]
pub use nanoflash_backend::{Error, ErrorClass};
#[cfg(feature = "espressif")]
#[doc(inline)]
pub use nanoflash_espressif as espressif;

#[cfg(test)]
extern crate std;
