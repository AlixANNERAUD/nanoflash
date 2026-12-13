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
use nanoflash_uf2::{Addressing, Family, PAYLOAD_SIZE, Segment, encode, family_for_chip};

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

/// Refuses a gap that the file fills with `0xFF` when it reaches another partition: the
/// bootloader writes the whole block, or erases the whole unit, so the part of that partition in
/// the gap would be lost.
///
/// The gap is `[from, to)`, as offsets in the flash. `label` is the piece before it. `unit` is
/// the erase unit of a family that is padded to it (`padded`), else the block of 256 bytes.
fn check_gap(
    board: &Board,
    layout: &ResolvedLayout,
    label: &str,
    (from, to): (u64, u64),
    (unit, padded): (u64, bool),
) -> Result<(), Error> {
    if from >= to {
        return Ok(());
    }
    let holds = |partition: &nanoflash_layout::layout::ResolvedPartition, address: u64| {
        partition.offset <= address && address < partition.end()
    };
    let own = layout
        .partitions
        .iter()
        .find(|partition| holds(partition, from.saturating_sub(1)));
    let other = layout.partitions.iter().find(|partition| {
        partition.offset < to
            && partition.end() > from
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
    let (action, word, loss) = if padded {
        ("erases whole erase units", "erase unit", "erased")
    } else {
        ("writes whole blocks", "block", "overwritten with 0xFF")
    };
    Err(failure(format!(
        "the UF2 bootloader of the chip \"{}\" {action} of 0x{unit:x} bytes, and the file fills the gap from 0x{from:x} to 0x{to:x} with 0xFF: \"{}\" of the board \"{}\" ends at 0x{from:x} in {inside}, and the gap reaches the partition \"{}\" (0x{:x} to 0x{:x}), which would be {loss}: end the data on a multiple of 0x{unit:x} (the {word}), or write the whole partition",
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
///
/// A family with [`Family::pads_to_unit`] (the RP2040 and the SAMD51) gets segments that end on
/// the erase unit, padded with `0xFF`, and a layout must not have a partition in the padding. For
/// the other families a segment ends on the block, and the bootloader keeps the bytes around it.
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
    // The unit of a segment: the erase unit for a family that loses the bytes around a block,
    // else the block of 256 bytes.
    //
    // A family that loses the bytes around a block gets segments that end on the erase unit,
    // padded with `0xFF`: the bootloader erases that unit anyway, and on the RP2040 the block
    // numbers stay in step with the sectors (the boot ROM erases the sector of a block the first
    // time that it sees a group of 16 block numbers). On the SAMD51 the padding can add the erase
    // of one block of 8 KiB, when only the padded rows differ from the flash. The check against
    // the layout below limits the loss to the partition of the image or to an area that no
    // partition holds. Pieces that start in the unit where a segment ends are part of that
    // segment.
    //
    // Another family keeps the bytes that the file does not hold, so a segment ends on the block,
    // and pieces that share a block are one segment. The rest of the last block is `0xFF`, and
    // the bootloader writes the whole block, so the same check against the layout applies.
    let erase_unit = family.erase_unit;
    let unit = if family.pads_to_unit {
        erase_unit
    } else {
        PAYLOAD_SIZE as u64
    };
    let below_base = |label: &str, address: u64| {
        failure(format!(
            "\"{label}\" of the board \"{}\" is at 0x{address:x}, below the base address 0x{base:x} of the flash",
            board.identifier
        ))
    };
    let relative = |label: &str, address: u64| {
        address
            .checked_sub(base)
            .ok_or_else(|| below_base(label, address))
    };
    // The units line up with the flash only when the base address is on a unit: the bootloader
    // erases and writes at the real addresses.
    if base % unit != 0 {
        return Err(failure(format!(
            "the layout of the board \"{}\" has the flash base address 0x{base:x}, which is not a multiple of 0x{unit:x}, the unit of the UF2 bootloader of the chip \"{}\": write a base-address that is a multiple of 0x{unit:x} in the [flash] table of the layout",
            board.identifier, board.chip
        )));
    }
    let padded = |address: u64| base.saturating_add(round_up(address.saturating_sub(base), unit));
    // Each group: the first address, the end of the data and the end after the padding.
    let mut groups: Vec<(u64, u64, u64)> = Vec::new();
    for piece in &pieces {
        let end = piece.start.saturating_add(piece.size);
        let offset = relative(piece.label, piece.start)?;
        // An erase entry is whole erase units, even when its start is in the padding of the
        // segment before: the bootloader erases the units of its own addresses.
        if piece.erase && (offset % erase_unit != 0 || piece.size % erase_unit != 0) {
            return Err(Error::MisalignedErase {
                entry: piece.label.to_string(),
                offset,
                size: piece.size,
                required: erase_unit,
            });
        }
        match groups.last_mut() {
            // A piece that starts where the segment before ends continues it: the blocks of
            // the two follow each other without a gap.
            Some((_, data_end, padded_end)) if piece.start <= *padded_end => {
                *data_end = (*data_end).max(end);
                *padded_end = padded(*data_end);
            }
            _ => {
                // The start of a segment is the start of a block, or of an erase unit.
                if offset % unit != 0 {
                    return Err(Error::MisalignedImage {
                        label: piece.label.to_string(),
                        offset,
                        required: unit,
                    });
                }
                groups.push((piece.start, end, padded(end)));
            }
        }
    }
    if family.given_as_number && groups.len() > 1 {
        let addresses: Vec<alloc::string::String> = groups
            .iter()
            .map(|(start, _, end)| format!("0x{start:x} to 0x{end:x}"))
            .collect();
        return Err(failure(format!(
            "the family of the chip \"{}\" of the board \"{}\" is given as a number, so nanoflash does not know how its bootloader erases flash, and it refuses a file with more than one segment (the RP2040 boot ROM, for example, loses a segment that shares a sector with another): the file has {} segments, at {}: use one image",
            board.chip,
            board.identifier,
            groups.len(),
            addresses.join(", ")
        )));
    }
    if let Some(layout) = &prepared.layout {
        // Every gap that the file fills with `0xFF`, between two pieces of a segment and after
        // the last one: no partition may lose its data there.
        let how = (unit, family.pads_to_unit);
        for (start, _, padded_end) in &groups {
            let mut cursor = *start;
            let mut label = "";
            for piece in pieces
                .iter()
                .filter(|piece| piece.start >= *start && piece.start < *padded_end)
            {
                let gap = (
                    relative(label, cursor)?,
                    relative(piece.label, piece.start)?,
                );
                check_gap(board, layout, label, gap, how)?;
                let end = piece.start.saturating_add(piece.size);
                if end > cursor {
                    cursor = end;
                    label = piece.label;
                }
            }
            let gap = (relative(label, cursor)?, relative(label, *padded_end)?);
            check_gap(board, layout, label, gap, how)?;
        }
    }
    let mut segments = Vec::with_capacity(groups.len());
    for (start, _, end) in groups {
        let size = end.saturating_sub(start);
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
            let from = usize::try_from(piece.start.saturating_sub(start)).unwrap_or(usize::MAX);
            let to = from.saturating_add(data.len());
            if let Some(target) = bytes.get_mut(from..to) {
                target.copy_from_slice(data);
            }
        }
        segments.push((start, bytes));
    }
    Ok(Plan { family, segments })
}

/// The UF2 file of a plan.
pub(crate) fn file(board: &Board, plan: &Plan) -> Result<Vec<u8>, Error> {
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
    file(board, &plan(board, &prepared)?)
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

    /// The only way for two pieces of one segment to have a gap between them is a UF2 image
    /// whose regions do not touch. A check of the image against its partition keeps such an image
    /// in one partition, so this builds the plan without that check.
    #[test]
    fn a_partition_in_the_gap_inside_a_segment_is_refused() {
        use super::super::prepare::{ImagePlacement, PreparedErase, SourceFormat};
        use nanoflash_backend::backend::Region;
        use nanoflash_layout::layout::Layout;

        let layout = "[flash]\nsize = \"2 MiB\"\nalignment = 256\nbase-address = 0x10000000\n[[partition]]\nname = \"application\"\nrole = \"firmware\"\noffset = 0x1000\nsize = 0x100\n[[partition]]\nname = \"settings\"\nrole = \"storage\"\nfilesystem = \"fat\"\nsize = 0x100\n[[partition]]\nname = \"data\"\nrole = \"storage\"\nfilesystem = \"fat\"\nsize = \"remaining\"\n";
        let definition = Layout::from_toml(layout).unwrap();
        let resolved = definition.resolve().unwrap();
        let image = |chip: &str, second: u64| {
            let manifest = Manifest::from_toml(&PICO.replace("rp2040", chip)).unwrap();
            let board = select_board(&manifest, None).unwrap().clone();
            // Two regions of 0x100 bytes in one image, the second `second` bytes after the first.
            let prepared = Prepared {
                layout: Some(resolved.clone()),
                definition: Some(definition.clone()),
                images: alloc::vec![PreparedImage {
                    label: "image at 0x1000".to_string(),
                    partition: None,
                    offset: 0x1000,
                    bytes: alloc::vec![0x11; usize::try_from(second + 0x100).unwrap()],
                    placement: ImagePlacement::Offset,
                    format: SourceFormat::Binary,
                    data_regions: Some(alloc::vec![
                        Region {
                            offset: 0,
                            size: 0x100
                        },
                        Region {
                            offset: second,
                            size: 0x100
                        },
                    ]),
                }],
                erase: Vec::<PreparedErase>::new(),
                warnings: Vec::new(),
            };
            (board, prepared)
        };
        let (board, prepared) = image("rp2040", 0x200);
        let error = plan(&board, &prepared).err().unwrap();
        let text = error.to_string();
        assert!(
            text.contains("\"settings\"") && text.contains("0x1100") && text.contains("0x1200"),
            "{text}"
        );
        // The nRF52840 keeps the bytes of the gap: two segments, nothing padded.
        let (board, prepared) = image("nrf52840", 0x1000);
        let plan = plan(&board, &prepared).unwrap();
        let sizes: Vec<(u64, usize)> = plan
            .segments
            .iter()
            .map(|(address, data)| (*address, data.len()))
            .collect();
        assert_eq!(sizes, [(0x1000_1000, 0x100), (0x1000_2000, 0x100)]);
    }
}
