//! A firmware that does nothing, for the Arduino Nano 33 BLE. It shows how the layout of the board
//! reaches the firmware and how `cargo run` flashes it.
#![no_std]
#![no_main]
// The `unsafe` that `#[cortex_m_rt::entry]` expands to does not count: the lint ignores code that
// a macro of another crate writes.
#![forbid(unsafe_code)]

use panic_halt as _;

/// The constants of the layout: `FLASH_SIZE`, and `OFFSET`, `SIZE` and `ADDRESS` of every
/// partition. Some of them are not used.
#[allow(dead_code)]
mod layout {
    include!(concat!(env!("OUT_DIR"), "/nanoflash_layout.rs"));
}

/// The size of the application partition. The firmware keeps it in the flash, so the constants
/// are part of the ELF file.
static APPLICATION_SIZE: u32 = layout::application::SIZE;

#[cortex_m_rt::entry]
fn main() -> ! {
    core::hint::black_box(&APPLICATION_SIZE);
    loop {
        core::hint::spin_loop();
    }
}
