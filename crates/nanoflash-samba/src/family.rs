// Flash geometry, buffer addresses, device identifiers and command formats come from observing bossac (arduino/BOSSA, BSD-3-Clause, behaviour reference only) and the ArduinoCore-samd bootloader (LGPL-2.1, protocol reference only); no code is taken from either. That the SAMD21 bootloader has the read command `R` comes from the source of the first. That the nRF52840 bootloader has none comes from the binary of the second (see `Family::reads_flash`).
//! The boards behind SAM-BA bootloaders and what differs between them.

/// What differs between the boards behind SAM-BA bootloaders.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Family {
    /// The chip name reported to callers.
    pub chip: &'static str,
    /// Size of the flash in bytes.
    pub flash_size: u64,
    /// Flash offset where the application starts: below it the bootloader lives.
    pub application_start: u64,
    /// Whether command addresses count from `application_start` instead of the flash start.
    pub relative_addresses: bool,
    /// The RAM address `S` and `Y` use for the write buffer.
    pub buffer: u32,
    /// The size the last chunk of an image is padded to with `0xFF`.
    pub write_unit: u64,
    /// Whether `X` erases from its address to the end of flash (otherwise `Y` erases the pages
    /// it programs and `X` erases nothing).
    pub erase_to_end: bool,
    /// Whether the bootloader has the command `R`, which reads memory. `R` takes the address of
    /// the memory map, which for the flash of the SAMD21 is the flash offset.
    ///
    /// The SAMD21 bootloader of ArduinoCore-samd (`bootloaders/zero`) has `R` in its source.
    /// For the nRF52840, nothing but a binary was available: `main` of
    /// `bootloaders/nano33ble/bootloader.bin` in arduino/ArduinoCore-nRF528x-mbedos (commit
    /// `d29121b43ea4cdf4108f5bf41dc71135d805432c`, 35768 bytes, SHA-256
    /// `e9797f7ffc43a0dcfa856f0445bebbc16c6d4519216da8d5b6822b37521a4f7a`, version line
    /// `Arduino Bootloader (SAM-BA extended) 2.0 [Arduino:IKXYZ]`). Its disassembly, with the
    /// debug information of the `bootloader.elf` beside it, shows that after a `#` the first byte
    /// of the command minus `0x49` (`I`) indexes a table of 18 bytes for `I` to `Z`. The entries
    /// of `I`, `K`, `N`, `S`, `V`, `X`, `Y` and `Z` lead to a handler. Every other letter,
    /// `R` included, leads to the code that drops the command without an answer. A lowercase
    /// command is out of the table and is dropped too. The version line lists only Arduino's
    /// extensions, so it does not prove this: the disassembly does. It was not checked on a real
    /// board, and a board can carry another version of the bootloader.
    pub reads_flash: bool,
}

/// The nRF52840 behind Arduino's mbed bootloader (Arduino Nano 33 BLE).
const NRF52840: Family = Family {
    chip: "nrf52840",
    flash_size: 0x10_0000,
    application_start: 0x1_0000,
    relative_addresses: true,
    buffer: 0x34,
    write_unit: 0x1000,
    erase_to_end: false,
    reads_flash: false,
};

const fn samd21(chip: &'static str) -> Family {
    Family {
        chip,
        flash_size: 0x4_0000,
        application_start: 0x2000,
        relative_addresses: false,
        buffer: 0x2000_4034,
        write_unit: 0x40,
        erase_to_end: true,
        reads_flash: true,
    }
}

const SAMD21J18A: Family = samd21("samd21j18a");
const SAMD21G18A: Family = samd21("samd21g18a");
const SAMD21E18A: Family = samd21("samd21e18a");

/// Where SAMD21 chips store their device identifier.
pub(crate) const DEVICE_IDENTIFIER_ADDRESS: u32 = 0x4100_2018;
/// The Cortex-M application interrupt and reset control register.
pub(crate) const AIRCR: u32 = 0xE000_ED0C;
/// The value that requests a system reset through `AIRCR` (key and `SYSRESETREQ`).
pub(crate) const SYSTEM_RESET: u32 = 0x05FA_0004;
/// The size of the RAM buffer, and of each chunk written and checked.
pub(crate) const BUFFER_SIZE: usize = 4096;

/// The family of the chip `name` as a manifest writes it: ASCII case and `-` or `_` do not count.
pub(crate) fn from_chip_name(name: &str) -> Option<&'static Family> {
    let significant = |text: &'static str| {
        text.bytes()
            .filter(|byte| !matches!(byte, b'-' | b'_'))
            .map(|byte| byte.to_ascii_lowercase())
    };
    let wanted = || {
        name.bytes()
            .filter(|byte| !matches!(byte, b'-' | b'_'))
            .map(|byte| byte.to_ascii_lowercase())
    };
    [&NRF52840, &SAMD21J18A, &SAMD21G18A, &SAMD21E18A]
        .into_iter()
        .find(|family| significant(family.chip).eq(wanted()))
}

/// The family of an identification line (`I`), or `None` when it is not an nRF52840.
pub(crate) fn from_identification(reply: &str) -> Option<&'static Family> {
    reply.starts_with("nRF52840").then_some(&NRF52840)
}

/// The family of a SAMD21 device identifier (the word at [`DEVICE_IDENTIFIER_ADDRESS`]), ignoring
/// the revision and die number bits.
pub(crate) fn from_device_identifier(value: u32) -> Option<&'static Family> {
    match value & 0xFFFF_00FF {
        0x1001_0000 => Some(&SAMD21J18A),
        0x1001_0005 | 0x1001_000F => Some(&SAMD21G18A),
        0x1001_000A => Some(&SAMD21E18A),
        _ => None,
    }
}

impl Family {
    /// The address to put in a command for the flash offset `offset`, or `None` when it is below
    /// the application start (relative addresses) or does not fit 32 bits.
    pub(crate) fn command_address(&self, offset: u64) -> Option<u32> {
        let address = if self.relative_addresses {
            offset.checked_sub(self.application_start)?
        } else {
            offset
        };
        u32::try_from(address).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_families() {
        assert_eq!(
            from_identification("nRF52840-QIAA").map(|f| f.chip),
            Some("nrf52840")
        );
        assert!(from_identification("R7FA4M1AB").is_none());
        let chip = |value| from_device_identifier(value).map(|f| f.chip);
        assert_eq!(chip(0x1001_0305), Some("samd21g18a"));
        assert_eq!(chip(0x1001_0300), Some("samd21j18a"));
        assert_eq!(chip(0x1001_000A), Some("samd21e18a"));
        assert_eq!(chip(0x1001_0002), None);
        let nrf = from_identification("nRF52840").unwrap();
        assert_eq!(nrf.command_address(0x10000), Some(0));
        assert_eq!(nrf.command_address(0x11000), Some(0x1000));
        assert_eq!(nrf.command_address(0xF000), None);
        assert_eq!(nrf.command_address(0x1_0000_0000 + 0x10000), None);
        let samd = from_device_identifier(0x1001_0005).unwrap();
        assert_eq!(samd.command_address(0x2000), Some(0x2000));
        assert_eq!(samd.command_address(0x1_0000_0000), None);
    }
}
