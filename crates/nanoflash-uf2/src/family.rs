//! The families of chips, which a UF2 file names so that a bootloader ignores the files of
//! another chip.
//!
//! The identifiers come from `uf2families.json` of the UF2 specification
//! (<https://github.com/microsoft/uf2/blob/master/utils/uf2families.json>). The addressing of the
//! Espressif families comes from the `README.md` and the source of TinyUF2 (Adafruit's UF2
//! bootloader, `ports/espressif`), which this crate uses as a behaviour reference only.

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
}

/// The name of a family that the user gave as a number.
const CUSTOM_NAME: &str = "custom";

const fn memory(name: &'static str, chip: &'static str, identifier: u32, base: u64) -> Family {
    Family {
        name,
        chip,
        identifier,
        addressing: Addressing::Memory,
        base_address: base,
    }
}

const fn application(name: &'static str, chip: &'static str, identifier: u32) -> Family {
    Family {
        name,
        chip,
        identifier,
        addressing: Addressing::Application,
        base_address: 0,
    }
}

/// The families that nanoflash knows, by chip.
///
/// The RP2350 is not in the table: its boot ROM has several families (Arm secure, Arm
/// non-secure, RISC-V) and an erratum that affects UF2 downloads, which nobody checked here.
/// A manifest can still name its family as a number.
const FAMILIES: &[Family] = &[
    memory("RP2040", "rp2040", 0xe48b_ff56, 0x1000_0000),
    memory("NRF52840", "nrf52840", 0xada5_2840, 0),
    memory("NRF52833", "nrf52833", 0x621e_937a, 0),
    memory("SAMD21", "samd21", 0x68ed_2b88, 0),
    memory("SAMD51", "samd51", 0x5511_4460, 0),
    application("ESP32S2", "esp32-s2", 0xbfdd_4eee),
    application("ESP32S3", "esp32-s3", 0xc47e_5767),
    application("ESP32P4", "esp32-p4", 0x3d30_8e94),
];

/// The characters of `text` that count when two chip names are compared: ASCII letters in
/// lowercase and digits, without `-` and `_`. This is the rule of `Board::matches_chip`.
fn significant(text: &str) -> impl Iterator<Item = u8> + '_ {
    text.bytes()
        .filter(|byte| !matches!(byte, b'-' | b'_'))
        .map(|byte| byte.to_ascii_lowercase())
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
        return Some(memory(CUSTOM_NAME, CUSTOM_NAME, identifier, 0));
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
