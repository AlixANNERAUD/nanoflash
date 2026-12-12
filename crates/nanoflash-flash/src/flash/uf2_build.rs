// The UF2 format is in the specification at https://github.com/microsoft/uf2; written for
// nanoflash, no code taken from elsewhere.
//! Building a UF2 file from the prepared images of a board.
//!
//! A UF2 bootloader has no erase command and no read-back: the file is the whole operation. An
//! erase entry becomes blocks of `0xFF`, as on AVR, where "erased" means "programmed with
//! `0xFF`". The file is the input of `flash_uf2` and the result of `image build --format uf2`.

use alloc::format;
use alloc::string::ToString;
use alloc::vec::Vec;

use nanoflash_backend::error::{Error, ErrorClass};
use nanoflash_layout::manifest::Board;
use nanoflash_uf2::{Addressing, Family, PAYLOAD_SIZE, Segment, encode, family_for_chip};

use super::prepare::{Prepared, place_for_flash, prepare, select_board};
use super::{ImageSource, ImageVerifier};
use nanoflash_layout::manifest::Manifest;

/// The data of a UF2 file by address, and the family that it is for.
pub(crate) struct Plan {
    pub(crate) family: Family,
    /// The segments by ascending address, without overlap. Each starts at a multiple of the
    /// payload size, as a block does.
    pub(crate) segments: Vec<(u64, Vec<u8>)>,
}

fn failure(message: impl Into<alloc::string::String>) -> Error {
    Error::Uf2 {
        message: message.into(),
        class: ErrorClass::Input,
    }
}

fn round_up(value: u64) -> u64 {
    let unit = PAYLOAD_SIZE as u64;
    value.div_ceil(unit).saturating_mul(unit)
}

/// The segments of the UF2 file for the prepared images and erase entries of `board`.
///
/// For a family of the memory map, the address of a segment is the base address of the flash
/// plus the offset. For a family of an application (the Espressif chips), the file holds the one
/// image, from address 0, and nothing is erased.
pub(crate) fn plan(board: &Board, prepared: &Prepared) -> Result<Plan, Error> {
    let family = family_for_chip(&board.chip).ok_or_else(|| {
        failure(format!(
            "nanoflash has no UF2 family for the chip \"{}\" of the board \"{}\": write chip = \"uf2:0x<family identifier>\" in the manifest",
            board.chip, board.identifier
        ))
    })?;
    if family.addressing == Addressing::Application {
        return match (prepared.images.as_slice(), prepared.erase.is_empty()) {
            ([image], true) => Ok(Plan {
                family,
                segments: alloc::vec![(0, image.bytes.clone())],
            }),
            _ => Err(failure(format!(
                "the UF2 bootloader of the chip \"{}\" writes one application image to the partition ota_0: the board \"{}\" needs exactly one image and no erase entry",
                board.chip, board.identifier
            ))),
        };
    }
    let base = prepared
        .layout
        .as_ref()
        .map_or(family.base_address, |layout| layout.flash.base_address);
    // Every range of the file: the images, then the erase entries, which hold only `0xFF`.
    let mut ranges: Vec<(u64, u64)> = Vec::new();
    for image in &prepared.images {
        let start = base.saturating_add(image.offset);
        let size = u64::try_from(image.bytes.len()).unwrap_or(u64::MAX);
        ranges.push((start, start.saturating_add(size)));
    }
    for entry in &prepared.erase {
        let start = base.saturating_add(entry.region.offset);
        ranges.push((start, start.saturating_add(entry.region.size)));
    }
    ranges.sort_unstable();
    // Ranges that share a block are one segment: the block is written whole.
    let mut groups: Vec<(u64, u64)> = Vec::new();
    for (start, end) in ranges {
        match groups.last_mut() {
            Some((_, group_end)) if start < round_up(*group_end) => {
                *group_end = (*group_end).max(end);
            }
            _ => groups.push((start, end)),
        }
    }
    let mut segments = Vec::with_capacity(groups.len());
    for (start, end) in groups {
        let size = end - start;
        let out_of_memory = || Error::OutOfMemory {
            what: "UF2 image".to_string(),
            size,
        };
        let length = usize::try_from(size).map_err(|_| out_of_memory())?;
        let mut bytes: Vec<u8> = Vec::new();
        bytes
            .try_reserve_exact(length)
            .map_err(|_| out_of_memory())?;
        bytes.resize(length, 0xFF);
        for image in &prepared.images {
            let from = base.saturating_add(image.offset);
            if from < start || from >= end {
                continue;
            }
            let from = usize::try_from(from - start).unwrap_or(usize::MAX);
            let to = from.saturating_add(image.bytes.len());
            if let Some(target) = bytes.get_mut(from..to) {
                target.copy_from_slice(&image.bytes);
            }
        }
        segments.push((start, bytes));
    }
    Ok(Plan { family, segments })
}

/// The UF2 file that holds the prepared images of `board`, or what is wrong with them.
pub(crate) fn file(board: &Board, prepared: &Prepared) -> Result<Vec<u8>, Error> {
    let plan = plan(board, prepared)?;
    let segments: Vec<Segment<'_>> = plan
        .segments
        .iter()
        .map(|(address, data)| Segment {
            address: *address,
            data,
        })
        .collect();
    encode(&segments, plan.family.identifier).map_err(|error| {
        failure(format!(
            "the images of the board \"{}\" do not make a UF2 file: {error}",
            board.identifier
        ))
    })
}

/// Builds the UF2 file of a board, `image_build` for the UF2 format.
///
/// The board is the one named `board_identifier`, or the only one of the manifest. The images
/// are checked as for a flash. `flash_size` places a layout whose flash size is `detect` for that
/// size; `None` builds for its minimum. Erase entries become blocks of `0xFF`.
pub async fn image_build_uf2<S: ImageSource>(
    manifest: &Manifest,
    board_identifier: Option<&str>,
    source: &mut S,
    verifier: &mut dyn ImageVerifier,
    flash_size: Option<u64>,
) -> Result<Vec<u8>, Error> {
    let board = select_board(manifest, board_identifier)?;
    let mut prepared = prepare(board, source, verifier).await?;
    if let Some(flash_size) = flash_size {
        if prepared.layout.is_none() {
            return Err(Error::FlashSizeNeedsDetectLayout);
        }
        prepared = place_for_flash(prepared, board, flash_size)?.0;
    }
    file(board, &prepared)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemorySource;
    use alloc::collections::BTreeMap;
    use nanoflash_uf2::decode;
    use pollster::block_on;

    fn build(board_text: &str, files: &[(&str, Vec<u8>)]) -> Result<Vec<u8>, Error> {
        let manifest = Manifest::from_toml(board_text).unwrap();
        let mut source = MemorySource {
            files: files
                .iter()
                .map(|(name, bytes)| (name.to_string(), bytes.clone()))
                .collect::<BTreeMap<_, _>>(),
        };
        block_on(image_build_uf2(&manifest, None, &mut source, &mut (), None))
    }

    const PICO: &str = "[[board]]\nidentifier = \"pico\"\nprotocol = \"uf2\"\nchip = \"rp2040\"\n[[board.image]]\noffset = 0x1000\npath = \"a.bin\"\n";

    #[test]
    fn a_binary_image_goes_to_the_base_address_of_the_family() {
        let file = build(PICO, &[("a.bin", alloc::vec![7; 300])]).unwrap();
        let decoded = decode(&file, Some(0xe48b_ff56)).unwrap();
        assert_eq!(decoded.segments.len(), 1);
        assert_eq!(decoded.segments[0].address, 0x1000_1000);
        assert_eq!(decoded.segments[0].data[..300], [7u8; 300]);
        assert_eq!(decoded.segments[0].data.len(), 512);
    }

    #[test]
    fn erase_entries_become_blocks_of_0xff() {
        let text = format!("{PICO}[[board.erase]]\noffset = 0x4000\nsize = 0x1000\n");
        let file = build(&text, &[("a.bin", alloc::vec![7; 256])]).unwrap();
        let decoded = decode(&file, None).unwrap();
        assert_eq!(decoded.segments.len(), 2);
        assert_eq!(decoded.segments[1].address, 0x1000_4000);
        assert!(decoded.segments[1].data.iter().all(|byte| *byte == 0xFF));
        assert_eq!(decoded.segments[1].data.len(), 0x1000);
    }

    #[test]
    fn an_application_family_takes_one_image_from_address_zero() {
        let text = "[[board]]\nidentifier = \"s3\"\nprotocol = \"uf2\"\nchip = \"esp32-s3\"\n[[board.image]]\noffset = 0x10000\npath = \"a.bin\"\n";
        let file = build(text, &[("a.bin", alloc::vec![3; 256])]).unwrap();
        let decoded = decode(&file, None).unwrap();
        assert_eq!(decoded.family, Some(0xc47e_5767));
        assert_eq!(decoded.segments[0].address, 0);
        let two = format!("{text}[[board.image]]\noffset = 0x20000\npath = \"a.bin\"\n");
        let error = build(&two, &[("a.bin", alloc::vec![3; 256])]).unwrap_err();
        assert!(error.to_string().contains("exactly one image"), "{error}");
    }

    #[test]
    fn a_chip_without_a_family_is_refused_with_the_way_out() {
        let text = PICO.replace("rp2040", "other");
        let error = build(&text, &[("a.bin", alloc::vec![7; 256])]).unwrap_err();
        assert!(error.to_string().contains("uf2:0x"), "{error}");
        let custom = PICO.replace("rp2040", "uf2:0x12345678");
        let file = build(&custom, &[("a.bin", alloc::vec![7; 256])]).unwrap();
        assert_eq!(decode(&file, None).unwrap().family, Some(0x1234_5678));
    }
}
