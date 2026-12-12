//! The information file of a UF2 bootloader.
//!
//! A bootloader shows a file `INFO_UF2.TXT` (in upper or lower case, as FAT is case-insensitive)
//! on its drive. The UF2 specification says that its presence tells a tool that a directory is a
//! UF2 board. Example from the specification:
//!
//! ```text
//! UF2 Bootloader v1.1.3 SFA
//! Model: Arduino Zero
//! Board-ID: SAMD21G18A-Zero-v0
//! ```
//!
//! The first line names the bootloader. TinyUF2 (`src/ghostfat.c`, a behaviour reference) writes
//! the same lines, then `Date:` and `Flash Size:`.

use alloc::borrow::ToOwned;
use alloc::string::String;

use crate::error::Uf2Error;

/// The name of the information file.
pub const INFORMATION_FILE: &str = "INFO_UF2.TXT";

/// How many bytes of the file are read: the file is a few lines long.
pub const INFORMATION_LIMIT: usize = 4096;

/// What the information file of a UF2 bootloader says.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BootloaderInformation {
    /// The first line: the name and version of the bootloader.
    pub bootloader: String,
    /// The value of `Model`: the name of the board.
    pub model: Option<String>,
    /// The value of `Board-ID`: the identifier of the board that the bootloader was built for.
    pub board_identifier: Option<String>,
}

/// The chips that a `Board-ID` starts with, in the order of the comparison: the first prefix that
/// matches wins, so a prefix comes after every longer one that it starts. A `Board-ID` is
/// compared without `-` and `_`, in lowercase.
///
/// The prefixes come from the boards that the bootloaders name: `RPI-RP2` (the boot ROM of the
/// RP2040), `SAMD21G18A-Zero-v0` (the UF2 specification), `nRF52840-...` (the Adafruit nRF52
/// bootloader) and `ESP32S3-DevKitC-v1.1` or `ESP32-S3-Feather-revC` (TinyUF2, `board.h` of each
/// board). The rows for the SAMD51 and the RP2350 are not checked on a board.
const CHIPS: &[(&str, &str)] = &[
    ("rpirp2", "rp2040"),
    ("rp2350", "rp2350"),
    ("nrf52840", "nrf52840"),
    ("nrf52833", "nrf52833"),
    ("samd21", "samd21"),
    ("samd51", "samd51"),
    ("esp32s31", "esp32-s31"),
    ("esp32s2", "esp32-s2"),
    ("esp32s3", "esp32-s3"),
    ("esp32p4", "esp32-p4"),
];

impl BootloaderInformation {
    /// Reads the information file `bytes`, of which only the first [`INFORMATION_LIMIT`] bytes
    /// count. Text that is not UTF-8 is read with the replacement character.
    pub fn parse(bytes: &[u8]) -> Result<BootloaderInformation, Uf2Error> {
        let bytes = bytes.get(..INFORMATION_LIMIT).unwrap_or(bytes);
        let text = String::from_utf8_lossy(bytes);
        let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
        let Some(bootloader) = lines.next() else {
            return Err(Uf2Error::InvalidInformation {
                reason: "the file is empty",
            });
        };
        let mut information = BootloaderInformation {
            bootloader: bootloader.to_owned(),
            model: None,
            board_identifier: None,
        };
        for line in lines {
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim();
            if value.is_empty() {
                continue;
            }
            // The first line of a key counts.
            if key.trim().eq_ignore_ascii_case("Model") && information.model.is_none() {
                information.model = Some(value.to_owned());
            } else if key.trim().eq_ignore_ascii_case("Board-ID")
                && information.board_identifier.is_none()
            {
                information.board_identifier = Some(value.to_owned());
            }
        }
        if information.model.is_none() && information.board_identifier.is_none() {
            return Err(Uf2Error::InvalidInformation {
                reason: "it has no Model line and no Board-ID line",
            });
        }
        Ok(information)
    }

    /// The chip of the board, from the start of its `Board-ID`, when the table knows it. The
    /// name is the one a manifest writes for the chip.
    pub fn chip(&self) -> Option<&'static str> {
        let identifier = self.board_identifier.as_deref()?;
        CHIPS
            .iter()
            .find(|(prefix, _)| {
                identifier
                    .bytes()
                    .filter(|byte| !matches!(byte, b'-' | b'_'))
                    .map(|byte| byte.to_ascii_lowercase())
                    .take(prefix.len())
                    .eq(prefix.bytes())
            })
            .map(|(_, chip)| *chip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPECIFICATION: &str =
        "UF2 Bootloader v1.1.3 SFA\nModel: Arduino Zero\nBoard-ID: SAMD21G18A-Zero-v0\n";
    const TINYUF2: &str = "TinyUF2 Bootloader 0.36.0\r\nModel: Espressif ESP32S3 DevKitC 1\r\nBoard-ID: ESP32S3-DevKitC-v1.1\r\nDate: Oct 29 2026\r\nFlash Size: 0x200000\r\n";

    #[test]
    fn the_example_of_the_specification_is_read() {
        let information = BootloaderInformation::parse(SPECIFICATION.as_bytes()).unwrap();
        assert_eq!(information.bootloader, "UF2 Bootloader v1.1.3 SFA");
        assert_eq!(information.model.as_deref(), Some("Arduino Zero"));
        assert_eq!(
            information.board_identifier.as_deref(),
            Some("SAMD21G18A-Zero-v0")
        );
        assert_eq!(information.chip(), Some("samd21"));
    }

    #[test]
    fn tinyuf2_has_carriage_returns_and_more_lines() {
        let information = BootloaderInformation::parse(TINYUF2.as_bytes()).unwrap();
        assert_eq!(information.bootloader, "TinyUF2 Bootloader 0.36.0");
        assert_eq!(
            information.board_identifier.as_deref(),
            Some("ESP32S3-DevKitC-v1.1")
        );
        assert_eq!(information.chip(), Some("esp32-s3"));
    }

    #[test]
    fn the_board_identifier_gives_the_chip() {
        for (identifier, chip) in [
            ("RPI-RP2", Some("rp2040")),
            ("RP2350", Some("rp2350")),
            ("nRF52840-Feather-revD", Some("nrf52840")),
            ("SAMD51J19A-Metro-v0", Some("samd51")),
            ("ESP32-S3-MatrixPortal-revB", Some("esp32-s3")),
            ("ESP32S2-Feather-revA", Some("esp32-s2")),
            ("ESP32S2FN4R2-S2Mini-1-0-0", Some("esp32-s2")),
            ("ESP32S31-FeatherS31D-01", Some("esp32-s31")),
            ("ESP32P4-FunctionEV-v1.4", Some("esp32-p4")),
            ("Vindie-S2-revA", None),
            ("", None),
        ] {
            let text = alloc::format!("Bootloader\nBoard-ID: {identifier}\nModel: x\n");
            let information = BootloaderInformation::parse(text.as_bytes()).unwrap();
            assert_eq!(information.chip(), chip, "{identifier}");
        }
        let without = BootloaderInformation::parse(b"Bootloader\nModel: Board\n").unwrap();
        assert_eq!(without.chip(), None);
    }

    #[test]
    fn text_that_is_not_an_information_file_is_refused() {
        for text in [
            &b""[..],
            b"\n\n",
            b"just a line\n",
            b"line\nnothing: useful\n",
        ] {
            assert!(
                matches!(
                    BootloaderInformation::parse(text),
                    Err(Uf2Error::InvalidInformation { .. })
                ),
                "{text:?}"
            );
        }
        // Bytes that are not UTF-8 do not stop the parser, and a long file is cut.
        let mut bytes = b"Boot\xff\nBoard-ID: RPI-RP2\n".to_vec();
        bytes.resize(INFORMATION_LIMIT * 3, b'x');
        assert_eq!(
            BootloaderInformation::parse(&bytes).unwrap().chip(),
            Some("rp2040")
        );
    }
}
