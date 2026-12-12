// The UF2 format is in the specification at https://github.com/microsoft/uf2; written for
// nanoflash, no code taken from elsewhere.
//! Reading a UF2 file into the flat image it describes.
//!
//! CircuitPython and MicroPython ship their firmware as UF2 files. The reader turns one into the
//! bytes from its lowest address to its highest, `0xFF` in the gaps, as the reader of Intel HEX
//! does, so every protocol writes it as it writes a binary image.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use nanoflash_backend::error::Error;
use nanoflash_uf2::{Addressing, Family, decode, family_for_chip, family_for_identifier};

/// A UF2 image as a flat image.
#[derive(Debug)]
pub(crate) struct FlatImage {
    /// The bytes from the lowest address to the highest, `0xFF` in the gaps.
    pub(crate) bytes: Vec<u8>,
    /// Whether the addresses of the file are addresses of the memory map. When they are not, the
    /// file holds one image that starts at address 0 and goes where it is placed.
    pub(crate) memory_addresses: bool,
    /// The parts of `bytes` that the file holds, as (offset from the first byte, size). The rest
    /// is a gap. The UF2 path writes these parts only, and the other protocols write the gaps
    /// as `0xFF`.
    pub(crate) data: Vec<(u64, u64)>,
}

fn rejected(path: &str, reason: String) -> Error {
    Error::ImageRejected {
        path: path.to_string(),
        reason,
    }
}

/// Reads the UF2 file `path` for the chip `chip`.
///
/// The blocks of other families are skipped when the table knows a family for the chip. The
/// first byte of the image must be at the address that the placement gives: `base_address` plus
/// `offset` for a file of the memory map, 0 for a file of an application (the file of an
/// Espressif chip). `maximum_span` bounds the size of the image and is checked before the image is
/// allocated.
pub(crate) fn uf2_image(
    path: &str,
    bytes: &[u8],
    chip: &str,
    base_address: Option<u64>,
    offset: u64,
    maximum_span: u64,
) -> Result<FlatImage, Error> {
    let family = family_for_chip(chip);
    let decoded = decode(bytes, family.map(|family| family.identifier))
        .map_err(|error| rejected(path, format!("the UF2 file is invalid: {error}")))?;
    let family: Option<Family> = family.or_else(|| decoded.family.and_then(family_for_identifier));
    // The file names a family of the table, and the chip of the board has none: the board must
    // be a chip of that family, or the image of another chip would be written. A chip written as
    // `uf2:0x...` names a family by number and is not compared.
    if let Some(named) = family
        && !chip.starts_with("uf2:")
        && !named.includes_chip(chip)
    {
        return Err(rejected(
            path,
            format!(
                "the UF2 file is for the family {} (0x{:08x}), not for the chip \"{chip}\" of the board",
                named.name, named.identifier
            ),
        ));
    }
    let memory_addresses = family.is_none_or(|family| family.addressing == Addressing::Memory);
    let (Some(first), Some(last)) = (decoded.segments.first(), decoded.segments.last()) else {
        return Err(rejected(path, "the UF2 file has no data".to_string()));
    };
    let start = first.address;
    let end = last
        .address
        .saturating_add(u64::try_from(last.data.len()).unwrap_or(u64::MAX));
    let span = end - start;
    if span > maximum_span {
        return Err(rejected(
            path,
            format!(
                "the UF2 image spans 0x{span:x} bytes from 0x{start:x}, more than the 0x{maximum_span:x} that the flash holds"
            ),
        ));
    }
    let expected = if memory_addresses {
        base_address
            .or(family.map(|family| family.base_address))
            .unwrap_or(0)
            .saturating_add(offset)
    } else {
        0
    };
    if start != expected {
        return Err(rejected(
            path,
            format!(
                "the UF2 image starts at 0x{start:x}, but the placement of the image gives 0x{expected:x}: place it at the flash offset that matches its first address"
            ),
        ));
    }
    let size = usize::try_from(span).map_err(|_| Error::OutOfMemory {
        what: format!("UF2 image \"{path}\""),
        size: span,
    })?;
    let mut image: Vec<u8> = Vec::new();
    image
        .try_reserve_exact(size)
        .map_err(|_| Error::OutOfMemory {
            what: format!("UF2 image \"{path}\""),
            size: span,
        })?;
    image.resize(size, 0xFF);
    let mut data: Vec<(u64, u64)> = Vec::new();
    data.try_reserve_exact(decoded.segments.len())
        .map_err(|_| Error::OutOfMemory {
            what: format!("UF2 image \"{path}\""),
            size: span,
        })?;
    for segment in &decoded.segments {
        let from = usize::try_from(segment.address - start).unwrap_or(usize::MAX);
        let to = from.saturating_add(segment.data.len());
        if let Some(target) = image.get_mut(from..to) {
            target.copy_from_slice(&segment.data);
            data.push((
                segment.address - start,
                u64::try_from(segment.data.len()).unwrap_or(u64::MAX),
            ));
        }
    }
    Ok(FlatImage {
        bytes: image,
        memory_addresses,
        data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanoflash_uf2::{Segment, encode};

    const FAMILY: u32 = 0xe48b_ff56;

    fn file(address: u64, data: &[u8]) -> Vec<u8> {
        encode(&[Segment { address, data }], FAMILY).unwrap()
    }

    #[test]
    fn a_file_of_the_memory_map_becomes_a_flat_image() {
        let data = [7u8; 300];
        let bytes = file(0x1000_0000, &data);
        let image = uf2_image("a.uf2", &bytes, "rp2040", Some(0x1000_0000), 0, 0x20_0000).unwrap();
        assert!(image.memory_addresses);
        assert_eq!(&image.bytes[..300], &data);
        assert_eq!(image.bytes.len(), 512);
        assert!(image.bytes[300..].iter().all(|byte| *byte == 0xFF));
    }

    #[test]
    fn the_base_address_comes_from_the_family_without_a_layout() {
        let bytes = file(0x1000_0000, &[1; 256]);
        assert!(uf2_image("a.uf2", &bytes, "rp2040", None, 0, 0x20_0000).is_ok());
    }

    #[test]
    fn a_misplaced_image_names_both_addresses() {
        let bytes = file(0x1000_0000, &[1; 256]);
        let error = uf2_image(
            "a.uf2",
            &bytes,
            "rp2040",
            Some(0x1000_0000),
            0x1000,
            0x20_0000,
        )
        .unwrap_err();
        let text = error.to_string();
        assert!(text.contains("starts at 0x10000000"), "{text}");
        assert!(text.contains("gives 0x10001000"), "{text}");
    }

    #[test]
    fn a_file_of_an_application_starts_at_zero_wherever_it_goes() {
        let bytes = encode(
            &[Segment {
                address: 0,
                data: &[5; 256],
            }],
            0xc47e_5767,
        )
        .unwrap();
        let image = uf2_image("a.uf2", &bytes, "esp32-s3", Some(0), 0x10000, 0x80_0000).unwrap();
        assert!(!image.memory_addresses);
        assert_eq!(image.bytes, [5u8; 256]);
    }

    #[test]
    fn the_span_is_checked_before_the_allocation() {
        let bytes = file(0x1000_0000, &[1; 256]);
        let error = uf2_image("a.uf2", &bytes, "rp2040", Some(0x1000_0000), 0, 0x80).unwrap_err();
        assert!(error.to_string().contains("more than the 0x80"), "{error}");
    }

    #[test]
    fn a_file_of_another_chip_is_refused() {
        let s3 = encode(
            &[Segment {
                address: 0,
                data: &[5; 256],
            }],
            0xc47e_5767,
        )
        .unwrap();
        // The board chip has no family of its own: the family of the file decides.
        let error = uf2_image("a.uf2", &s3, "esp32", Some(0), 0, 0x80_0000).unwrap_err();
        let text = error.to_string();
        assert!(
            text.contains("ESP32S3") && text.contains("\"esp32\""),
            "{text}"
        );
        assert!(uf2_image("a.uf2", &s3, "esp32-s3", Some(0), 0, 0x80_0000).is_ok());
        assert!(uf2_image("a.uf2", &s3, "uf2:0xc47e5767", Some(0), 0, 0x80_0000).is_ok());
        // A variant of a chip belongs to the family of the chip.
        let samd21 = encode(
            &[Segment {
                address: 0,
                data: &[1; 256],
            }],
            0x68ed_2b88,
        )
        .unwrap();
        assert!(uf2_image("a.uf2", &samd21, "samd21g18a", Some(0), 0, 0x1000).is_ok());
        assert!(uf2_image("a.uf2", &samd21, "samd51j19a", Some(0), 0, 0x1000).is_err());
    }

    #[test]
    fn a_broken_file_is_refused_with_its_name() {
        let error = uf2_image("a.uf2", &[0; 100], "rp2040", None, 0, 0x1000).unwrap_err();
        let text = error.to_string();
        assert!(text.contains("a.uf2") && text.contains("invalid"), "{text}");
    }
}
