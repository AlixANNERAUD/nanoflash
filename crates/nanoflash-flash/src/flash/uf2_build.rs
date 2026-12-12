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
use nanoflash_layout::layout::{ResolvedLayout, Role};
use nanoflash_layout::manifest::Board;
use nanoflash_uf2::{Addressing, Family, Segment, encode, family_for_chip};

use super::prepare::{Prepared, PreparedImage, place_for_flash, prepare, select_board};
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

fn round_up(value: u64, unit: u64) -> u64 {
    value.div_ceil(unit).saturating_mul(unit)
}

/// A copy of `bytes` whose allocation can fail.
fn copy(bytes: &[u8]) -> Result<Vec<u8>, Error> {
    let mut copy: Vec<u8> = Vec::new();
    copy.try_reserve_exact(bytes.len())
        .map_err(|_| Error::OutOfMemory {
            what: "UF2 image".to_string(),
            size: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        })?;
    copy.extend_from_slice(bytes);
    Ok(copy)
}

/// Refuses a piece whose last erase unit reaches into another partition: the bootloader erases the
/// whole unit, so the part of that partition in it would become `0xFF`.
fn check_last_unit(
    board: &Board,
    layout: &ResolvedLayout,
    label: &str,
    end: u64,
    unit: u64,
) -> Result<(), Error> {
    let unit_end = round_up(end, unit);
    if unit_end == end {
        return Ok(());
    }
    let holds = |partition: &nanoflash_layout::layout::ResolvedPartition, address: u64| {
        partition.offset <= address && address < partition.end()
    };
    let own = layout
        .partitions
        .iter()
        .find(|partition| holds(partition, end.saturating_sub(1)));
    let other = layout.partitions.iter().find(|partition| {
        partition.offset < unit_end
            && partition.end() > end
            && own.is_none_or(|own| own.definition.name != partition.definition.name)
    });
    let Some(other) = other else {
        return Ok(());
    };
    let inside = own.map_or_else(
        || "no partition".to_string(),
        |own| {
            format!(
                "the partition \"{}\" (0x{:x} to 0x{:x})",
                own.definition.name,
                own.offset,
                own.end()
            )
        },
    );
    Err(failure(format!(
        "the UF2 bootloader of the chip \"{}\" erases whole units of 0x{unit:x} bytes: \"{}\" of the board \"{}\" ends at 0x{end:x} in {inside}, and the unit up to 0x{unit_end:x} reaches the partition \"{}\" (0x{:x} to 0x{:x}), which would be erased: end it on a multiple of 0x{unit:x}",
        board.chip,
        label,
        board.identifier,
        other.definition.name,
        other.offset,
        other.end()
    )))
}

/// One part of the file: the data of an image, or an erase entry, which is blocks of `0xFF`.
struct Piece<'a> {
    label: &'a str,
    /// The address of the first byte.
    start: u64,
    /// The data. `None` for an erase entry.
    bytes: Option<&'a [u8]>,
    /// The size in bytes.
    size: u64,
    /// The size of an erase entry must be a multiple of the erase unit too.
    erase: bool,
}

/// The parts of an image that the file holds: the regions of a UF2 image, else the whole image.
fn image_pieces<'a>(image: &'a PreparedImage, base: u64) -> Vec<Piece<'a>> {
    let whole = |offset: u64, bytes: &'a [u8]| Piece {
        label: &image.label,
        start: base.saturating_add(image.offset).saturating_add(offset),
        bytes: Some(bytes),
        size: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        erase: false,
    };
    match &image.data_regions {
        Some(regions) => regions
            .iter()
            .filter_map(|region| {
                let from = usize::try_from(region.offset).ok()?;
                let to = from.checked_add(usize::try_from(region.size).ok()?)?;
                Some(whole(region.offset, image.bytes.get(from..to)?))
            })
            .collect(),
        None => alloc::vec![whole(0, &image.bytes)],
    }
}

/// The partition `ota_0` of a layout, where TinyUF2 writes: the update partition of slot 0.
fn check_application_partition(
    board: &Board,
    layout: &ResolvedLayout,
    image: &PreparedImage,
) -> Result<(), Error> {
    let slot_zero = layout
        .partitions
        .iter()
        .find(|partition| partition.definition.role == Role::Update { slot: 0 });
    let Some(slot_zero) = slot_zero else {
        return Err(failure(format!(
            "the UF2 bootloader of the chip \"{}\" writes the image to the partition of the role update and slot 0, and the layout of the board \"{}\" has none",
            board.chip, board.identifier
        )));
    };
    if image.partition.as_deref() == Some(slot_zero.definition.name.as_str()) {
        return Ok(());
    }
    let (start, end) = (slot_zero.offset, slot_zero.end());
    Err(failure(format!(
        "the UF2 bootloader of the chip \"{}\" writes the image to the partition \"{}\" (0x{start:x} to 0x{end:x}), but the image \"{}\" of the board \"{}\" is at offset 0x{:x}: place it in that partition",
        board.chip, slot_zero.definition.name, image.label, board.identifier, image.offset
    )))
}

/// The segments of the UF2 file for the prepared images and erase entries of `board`.
///
/// For a family of the memory map, the address of a segment is the base address of the flash
/// plus the offset. Only the data of the images is in the file: the gaps of a UF2 image stay as
/// they are on the board. For a family of an application (the Espressif chips), the file holds
/// the one image, from address 0, and nothing is erased; the image must be in the partition that
/// the bootloader writes. Every segment must start on the erase unit of the family, and the check
/// runs before anything is written.
pub(crate) fn plan(board: &Board, prepared: &Prepared) -> Result<Plan, Error> {
    let family = family_for_chip(&board.chip).ok_or_else(|| {
        failure(format!(
            "nanoflash has no UF2 family for the chip \"{}\" of the board \"{}\": write chip = \"uf2:0x<family identifier>\" in the manifest",
            board.chip, board.identifier
        ))
    })?;
    if family.addressing == Addressing::Application {
        return match (prepared.images.as_slice(), prepared.erase.is_empty()) {
            ([image], true) => {
                if let Some(layout) = &prepared.layout {
                    check_application_partition(board, layout, image)?;
                }
                Ok(Plan {
                    family,
                    segments: alloc::vec![(0, copy(&image.bytes)?)],
                })
            }
            _ => Err(failure(format!(
                "the UF2 bootloader of the chip \"{}\" writes one application image to the partition ota_0: the board \"{}\" needs exactly one image and no erase entry",
                board.chip, board.identifier
            ))),
        };
    }
    let base = match prepared
        .layout
        .as_ref()
        .map(|layout| layout.flash.base_address)
    {
        Some(layout_base) if family.base_address != 0 && layout_base != family.base_address => {
            return Err(failure(format!(
                "the layout of the board \"{}\" has the flash base address 0x{layout_base:x}, and the UF2 family of the chip \"{}\" has 0x{:x}: write base-address = 0x{:x} in the [flash] table of the layout",
                board.identifier, board.chip, family.base_address, family.base_address
            )));
        }
        Some(layout_base) => layout_base,
        None => family.base_address,
    };
    // Every part of the file: the data of the images, and the erase entries, which hold only
    // `0xFF`.
    let mut pieces: Vec<Piece<'_>> = Vec::new();
    for image in &prepared.images {
        pieces.extend(image_pieces(image, base));
    }
    for entry in &prepared.erase {
        pieces.push(Piece {
            label: &entry.label,
            start: base.saturating_add(entry.region.offset),
            bytes: None,
            size: entry.region.size,
            erase: true,
        });
    }
    pieces.sort_unstable_by_key(|piece| piece.start);
    // The bootloader erases whole units, and the RP2040 chooses the sector to erase from the
    // number of the block, not from its address. So every segment ends on the erase unit, padded
    // with `0xFF`: the bootloader erases that unit anyway, and the block numbers stay in step with
    // the sectors. Pieces that start in the unit where a segment ends are part of that segment.
    // The start of a segment is the start of an erase, so it must be on the erase unit.
    let unit = family.erase_unit;
    let padded = |address: u64| base.saturating_add(round_up(address.saturating_sub(base), unit));
    // Each group: the first address, the end of the data and the end after the padding.
    let mut groups: Vec<(u64, u64, u64)> = Vec::new();
    for piece in &pieces {
        let end = piece.start.saturating_add(piece.size);
        match groups.last_mut() {
            Some((_, data_end, padded_end)) if piece.start < *padded_end => {
                *data_end = (*data_end).max(end);
                *padded_end = padded(*data_end);
            }
            _ => {
                let offset = piece.start - base;
                if offset % unit != 0 {
                    return Err(if piece.erase {
                        Error::MisalignedErase {
                            entry: piece.label.to_string(),
                            offset,
                            size: piece.size,
                            required: unit,
                        }
                    } else {
                        Error::MisalignedImage {
                            label: piece.label.to_string(),
                            offset,
                            required: unit,
                        }
                    });
                }
                groups.push((piece.start, end, padded(end)));
            }
        }
        if piece.erase && piece.size % unit != 0 {
            return Err(Error::MisalignedErase {
                entry: piece.label.to_string(),
                offset: piece.start - base,
                size: piece.size,
                required: unit,
            });
        }
    }
    if let Some(layout) = &prepared.layout {
        // The last unit of a segment: what it holds beyond the data is erased.
        for (start, data_end, padded_end) in &groups {
            let last = pieces
                .iter()
                .filter(|piece| piece.start >= *start && piece.start < *padded_end)
                .max_by_key(|piece| piece.start.saturating_add(piece.size));
            if let Some(last) = last {
                check_last_unit(board, layout, last.label, *data_end - base, unit)?;
            }
        }
    }
    let mut segments = Vec::with_capacity(groups.len());
    for (start, _, end) in groups {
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
        for piece in &pieces {
            let Some(data) = piece.bytes else { continue };
            if piece.start < start || piece.start >= end {
                continue;
            }
            let from = usize::try_from(piece.start - start).unwrap_or(usize::MAX);
            let to = from.saturating_add(data.len());
            if let Some(target) = bytes.get_mut(from..to) {
                target.copy_from_slice(data);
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
        // The segment is padded with 0xFF to the erase unit of the family.
        assert_eq!(decoded.segments[0].data.len(), 0x1000);
        assert!(
            decoded.segments[0].data[300..]
                .iter()
                .all(|byte| *byte == 0xFF)
        );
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
