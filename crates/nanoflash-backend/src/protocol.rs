//! What each protocol can erase and address: the flash checks and the AVR backend share these
//! limits.

use nanoflash_layout::manifest::Protocol;

/// The erase unit of a protocol: images start at a multiple of it, and the sectors an image ends
/// in are erased whole. The Espressif ROM loader erases sectors of 4 KiB; the nRF52840 programs
/// and erases whole 4 KiB pages, which the 256-byte rows of the SAMD21 divide. The AVR
/// bootloaders write whole pages: the largest page of the chips of each protocol.
pub fn erase_unit(protocol: Protocol) -> u64 {
    match protocol {
        Protocol::Espressif | Protocol::Samba => 0x1000,
        Protocol::Stk500v1 | Protocol::Avr109 => 0x80,
        Protocol::Stk500v2 => 0x100,
        // A protocol that this match does not know yet: the largest unit, which is the safest.
        _ => 0x1000,
    }
}

/// The end of what a protocol can address: its offsets and sizes are 32-bit words, except for
/// STK500v1 and AVR109, whose 16-bit word addresses reach 128 KiB.
pub fn address_limit(protocol: Protocol) -> u64 {
    match protocol {
        Protocol::Espressif | Protocol::Samba | Protocol::Stk500v2 => 1 << 32,
        Protocol::Stk500v1 | Protocol::Avr109 => 1 << 17,
        // A protocol that this match does not know yet: the smallest limit, which is the safest.
        _ => 1 << 17,
    }
}
