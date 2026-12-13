//! The families of chips, which a UF2 file names so that a bootloader ignores the files of
//! another chip.
//!
//! The identifiers come from `uf2families.json` of the UF2 specification
//! (<https://github.com/microsoft/uf2/blob/master/utils/uf2families.json>). The addressing of the
//! Espressif families comes from the `README.md` and the source of TinyUF2 (Adafruit's UF2
//! bootloader, `ports/espressif`, release 0.36.0: the chips ESP32-S2, ESP32-S3, ESP32-S31 and
//! ESP32-P4), which this crate uses as a behaviour reference only.

/// What the address of a block means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Addressing {
    /// The address of a block is an address of the memory map of the chip: the base address of
    /// its flash plus the offset of the data.
    Memory,
    /// The bootloader writes one application only, in its application partition. The address of
    /// a block is an offset from the start of that partition, and the file holds one image that
    /// starts at address 0. TinyUF2 does this on the Espressif chips: it writes the partition
    /// `ota_0` and refuses a write outside it.
    Application,
}

/// A family of chips, as the table of the UF2 specification names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Family {
    /// The short name of the family in the table of the specification, such as `RP2040`.
    pub name: &'static str,
    /// The chip, as a manifest writes it, such as `rp2040`.
    pub chip: &'static str,
    /// The identifier that every block of a file carries.
    pub identifier: u32,
    /// What the address of a block means.
    pub addressing: Addressing,
    /// The address of the first byte of flash in the memory map of the chip, for the families
    /// with [`Addressing::Memory`]. A layout with `base-address` overrides it.
    pub base_address: u64,
    /// The unit that the bootloader erases when it writes, in bytes: the start of every segment
    /// of a file is a multiple of it, or the bootloader erases data that the file does not hold.
    /// The row of the SAMD51 is 8 KiB, the page of the other families is 4 KiB.
    pub erase_unit: u64,
    /// Whether every segment of a file must end on the erase unit, padded with `0xFF`.
    ///
    /// This is true when the bootloader loses the bytes around a block: the SAMD51 erases a whole
    /// block of 8 KiB at the first row that differs, and the RP2040 boot ROM chooses the sector
    /// to erase from the number of the block, so a segment that ends inside a sector makes the
    /// next blocks skip the erase of their own sector. It is false when the bootloader keeps the
    /// bytes that the file does not hold (the Adafruit bootloader of the nRF52 and TinyUF2 read a
    /// page, patch the block in and write the page back, and the SAMD21 erases one row of 256
    /// bytes for each block). A family that the table does not have is false.
    pub pads_to_unit: bool,
    /// Whether the user gave the family as a number (`uf2:0x...`): nanoflash knows nothing about
    /// its bootloader.
    pub given_as_number: bool,
}

/// The erase unit of the families that have no bigger one: 4 KiB.
const DEFAULT_ERASE_UNIT: u64 = 0x1000;

/// The name of a family that the user gave as a number.
const CUSTOM_NAME: &str = "custom";

const fn memory(name: &'static str, chip: &'static str, identifier: u32, base: u64) -> Family {
    Family {
        name,
        chip,
        identifier,
        addressing: Addressing::Memory,
        base_address: base,
        erase_unit: DEFAULT_ERASE_UNIT,
        pads_to_unit: false,
        given_as_number: false,
    }
}

/// The same family, whose files are padded to `erase_unit`.
const fn padded(family: Family, erase_unit: u64) -> Family {
    Family {
        erase_unit,
        pads_to_unit: true,
        ..family
    }
}

const fn application(name: &'static str, chip: &'static str, identifier: u32) -> Family {
    Family {
        name,
        chip,
        identifier,
        addressing: Addressing::Application,
        base_address: 0,
        erase_unit: DEFAULT_ERASE_UNIT,
        pads_to_unit: false,
        given_as_number: false,
    }
}

/// The families that nanoflash knows, by chip.
///
/// The RP2350 is not in the table: its boot ROM has several families (Arm secure, Arm
/// non-secure, RISC-V) and an erratum that affects UF2 downloads, which nobody checked here.
/// A manifest can still name its family as a number.
const FAMILIES: &[Family] = &[
    // The boot ROM erases the 4 KiB sector of a block the first time that it sees a block number
    // of a new group of 16 (`_write_uf2_page` in `bootrom/virtual_disk.c` of `pico-bootrom-rp2040`).
    padded(memory("RP2040", "rp2040", 0xe48b_ff56, 0x1000_0000), 0x1000),
    // The Adafruit bootloader keeps the bytes around a block: it reads the 4 KiB page into a
    // cache, patches the block in and writes the page back (`flash_nrf5x_write` in
    // `src/flash_nrf5x.c` of `Adafruit_nRF52_Bootloader`).
    memory("NRF52840", "nrf52840", 0xada5_2840, 0),
    memory("NRF52833", "nrf52833", 0x621e_937a, 0),
    // The bootloader erases and writes one row of 256 bytes for each block (`flash_write_row` in
    // `src/flash_samd21.c` of `uf2-samdx1`).
    memory("SAMD21", "samd21", 0x68ed_2b88, 0),
    // The bootloader of the SAMD51 erases a whole 8 KiB block of the NVM at the first row of the
    // block that differs (`flash_write_row` in `src/flash_samd51.c` of `uf2-samdx1`).
    padded(memory("SAMD51", "samd51", 0x5511_4460, 0), 0x2000),
    application("ESP32S2", "esp32-s2", 0xbfdd_4eee),
    application("ESP32S3", "esp32-s3", 0xc47e_5767),
    application("ESP32P4", "esp32-p4", 0x3d30_8e94),
    // The README of TinyUF2 (`ports/espressif`) names this family for the ESP32-S31.
    application("ESP32S31", "esp32-s31", 0x3101_f7c1),
];

/// The characters of `text` that count when two chip names are compared: ASCII letters in
/// lowercase and digits, without `-` and `_`. This is the rule of `Board::matches_chip`.
fn significant(text: &str) -> impl Iterator<Item = u8> + '_ {
    text.bytes()
        .filter(|byte| !matches!(byte, b'-' | b'_'))
        .map(|byte| byte.to_ascii_lowercase())
}

impl Family {
    /// Whether `chip` is a chip of this family: its name starts with the name of the chip of the
    /// family, ignoring case, `-` and `_`, and no digit follows that name. A chip is a member when
    /// it is the chip itself (`esp32-s3`) or a variant of it with a longer name (`samd21g18a` for
    /// `samd21`). `esp32` is not a member of `esp32-s3`, and `esp32-s31` is not either.
    pub fn includes_chip(&self, chip: &str) -> bool {
        let mut own = significant(self.chip);
        let mut given = significant(chip);
        // A digit after the name makes another chip: `esp32-s31` is not an `esp32-s3`.
        own.all(|byte| given.next() == Some(byte))
            && !given.next().is_some_and(|b| b.is_ascii_digit())
    }
}

/// The number that `text` writes: hexadecimal with `0x`, or decimal.
fn parse_number(text: &str) -> Option<u32> {
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(digits) => u32::from_str_radix(digits, 16).ok(),
        None => text.parse().ok(),
    }
}

/// The family of the chip `chip`, as a manifest writes it.
///
/// The text `uf2:0x12345678` (or a decimal number) names a family that the table does not have:
/// its blocks hold addresses of the memory map, from address 0.
pub fn family_for_chip(chip: &str) -> Option<Family> {
    if let Some(number) = chip.strip_prefix("uf2:") {
        let identifier = parse_number(number.trim())?;
        return Some(Family {
            given_as_number: true,
            ..memory(CUSTOM_NAME, CUSTOM_NAME, identifier, 0)
        });
    }
    FAMILIES
        .iter()
        .find(|family| significant(family.chip).eq(significant(chip)))
        .copied()
}

/// The family that has the identifier `identifier` in the table, for messages.
pub fn family_for_identifier(identifier: u32) -> Option<Family> {
    FAMILIES
        .iter()
        .find(|family| family.identifier == identifier)
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn the_table_has_unique_chips_and_identifiers() {
        for (index, family) in FAMILIES.iter().enumerate() {
            for other in &FAMILIES[index + 1..] {
                assert_ne!(family.identifier, other.identifier, "{}", family.name);
                assert_ne!(family.chip, other.chip);
            }
            // A chip name is written the way a manifest writes it: in lowercase.
            assert!(family.chip.bytes().all(|byte| !byte.is_ascii_uppercase()));
        }
    }

    #[test]
    fn chips_match_as_boards_do() {
        assert_eq!(family_for_chip("RP2040").map(|f| f.name), Some("RP2040"));
        assert_eq!(family_for_chip("rp_2040"), family_for_chip("rp2040"));
        assert_eq!(
            family_for_chip("ESP32-S3").map(|family| family.identifier),
            Some(0xc47e_5767)
        );
        assert_eq!(family_for_chip("esp32s3"), family_for_chip("esp32-s3"));
        assert_eq!(
            family_for_chip("ESP32-S31").map(|family| family.identifier),
            Some(0x3101_f7c1)
        );
        assert_eq!(family_for_chip("esp32"), None);
        assert_eq!(family_for_chip("rp2350"), None);
        assert_eq!(family_for_chip(""), None);
    }

    #[test]
    fn addressing_follows_the_bootloader() {
        let pico = family_for_chip("rp2040").unwrap();
        assert_eq!(pico.addressing, Addressing::Memory);
        assert_eq!(pico.base_address, 0x1000_0000);
        let nrf = family_for_chip("nrf52840").unwrap();
        assert_eq!((nrf.addressing, nrf.base_address), (Addressing::Memory, 0));
        let esp = family_for_chip("esp32-s3").unwrap();
        assert_eq!(esp.addressing, Addressing::Application);
    }

    #[test]
    fn the_samd51_erases_blocks_of_8_kib() {
        assert_eq!(family_for_chip("samd51").unwrap().erase_unit, 0x2000);
        assert_eq!(family_for_chip("samd21").unwrap().erase_unit, 0x1000);
        assert_eq!(family_for_chip("uf2:0x1").unwrap().erase_unit, 0x1000);
    }

    #[test]
    fn only_the_families_that_lose_the_bytes_around_a_block_are_padded() {
        let padded: Vec<&str> = FAMILIES
            .iter()
            .filter(|family| family.pads_to_unit)
            .map(|family| family.chip)
            .collect();
        assert_eq!(padded, ["rp2040", "samd51"]);
        assert!(!family_for_chip("uf2:0x1").unwrap().pads_to_unit);
        assert!(family_for_chip("uf2:0x1").unwrap().given_as_number);
        assert!(FAMILIES.iter().all(|family| !family.given_as_number));
    }

    #[test]
    fn a_family_includes_its_chip_and_the_variants() {
        let samd21 = family_for_chip("samd21").unwrap();
        assert!(samd21.includes_chip("SAMD21G18A"));
        assert!(samd21.includes_chip("samd21"));
        assert!(!samd21.includes_chip("samd51j19a"));
        let s3 = family_for_chip("esp32-s3").unwrap();
        assert!(s3.includes_chip("esp32s3"));
        assert!(s3.includes_chip("ESP32-S3"));
        assert!(!s3.includes_chip("esp32"));
        assert!(!s3.includes_chip("esp32-s2"));
        // The names share a prefix, and the chips are different.
        assert!(!s3.includes_chip("esp32-s31"));
        let s31 = family_for_chip("esp32-s31").unwrap();
        assert!(s31.includes_chip("esp32s31"));
        assert!(!s31.includes_chip("esp32-s3"));
        assert!(!s3.includes_chip(""));
    }

    #[test]
    fn a_family_can_be_a_number() {
        let hexadecimal = family_for_chip("uf2:0x12345678").unwrap();
        assert_eq!(hexadecimal.identifier, 0x1234_5678);
        assert_eq!(hexadecimal.name, "custom");
        assert_eq!(hexadecimal.addressing, Addressing::Memory);
        assert_eq!(family_for_chip("uf2:305419896"), Some(hexadecimal));
        assert_eq!(family_for_chip("uf2: 0x12345678 "), Some(hexadecimal));
        for invalid in [
            "uf2:",
            "uf2:0x",
            "uf2:0x1_0000_0000",
            "uf2:-1",
            "uf2:rp2040",
        ] {
            assert_eq!(family_for_chip(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn identifiers_are_found() {
        assert_eq!(
            family_for_identifier(0xe48b_ff56).map(|family| family.chip),
            Some("rp2040")
        );
        assert_eq!(family_for_identifier(0), None);
    }
}
