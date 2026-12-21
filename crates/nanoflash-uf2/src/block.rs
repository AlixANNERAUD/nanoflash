//! The blocks of a UF2 file, written and read.
//!
//! Source: the UF2 specification (<https://github.com/microsoft/uf2>, MIT). A file is a sequence
//! of blocks of 512 bytes. Every field is a 32-bit integer in little-endian order, except the
//! data:
//!
//! | Offset | Size | Value |
//! | --- | --- | --- |
//! | 0 | 4 | first magic number `0x0A324655` |
//! | 4 | 4 | second magic number `0x9E5D5157` |
//! | 8 | 4 | flags |
//! | 12 | 4 | target address |
//! | 16 | 4 | number of bytes of data |
//! | 20 | 4 | block number |
//! | 24 | 4 | number of blocks in the file |
//! | 28 | 4 | family identifier (with the flag `0x2000`), else the size of the file |
//! | 32 | 476 | data, padded with zeros |
//! | 508 | 4 | final magic number `0x0AB16F30` |

use alloc::vec::Vec;

use crate::error::Uf2Error;

/// The size of a block in bytes.
pub const BLOCK_SIZE: usize = 512;
/// The number of bytes of data that the encoder puts in a block. The specification says that 256
/// is always correct: it makes the address of a block follow from its position in the file.
pub const PAYLOAD_SIZE: usize = 256;
/// The largest number of bytes of data that a block can hold.
const MAXIMUM_PAYLOAD_SIZE: usize = 476;

const FIRST_MAGIC: u32 = 0x0A32_4655;
const SECOND_MAGIC: u32 = 0x9E5D_5157;
const FINAL_MAGIC: u32 = 0x0AB1_6F30;

/// The block is a comment: the bootloader must not write it to flash.
const FLAG_NOT_MAIN_FLASH: u32 = 0x0000_0001;
/// The file is a container of other files.
const FLAG_FILE_CONTAINER: u32 = 0x0000_1000;
/// The last header field is a family identifier.
const FLAG_FAMILY_IDENTIFIER: u32 = 0x0000_2000;
/// Extension tags follow the data of the block.
const FLAG_EXTENSION_TAGS: u32 = 0x0000_8000;
/// The extension tag of the RP2350 boot ROM that tells it to ignore the block: a tag of 4 bytes
/// with the type 0x9957e3 (`UF2_EXTENSION_RP2_IGNORE_BLOCK` in `boot/uf2.h` of the Pico SDK).
/// The files for the RP2350 start with such a block of the family `absolute` at 0x10ffff00, for
/// the erratum RP2350-E10 of the chip.
const RP2_IGNORE_BLOCK: u32 = 0x9957_e304;

/// The byte of an erased flash, which fills the end of the last block of a segment.
const ERASED: u8 = 0xFF;

/// A piece of data and the address it goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment<'a> {
    /// The address of the first byte, a multiple of [`PAYLOAD_SIZE`].
    pub address: u64,
    /// The bytes.
    pub data: &'a [u8],
}

/// A piece of data that a UF2 file holds, with the address it goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedSegment {
    /// The address of the first byte.
    pub address: u64,
    /// The bytes.
    pub data: Vec<u8>,
}

/// What a UF2 file holds for one family.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    /// The family of the blocks that were kept, when they name one.
    pub family: Option<u32>,
    /// The data, by ascending address. Blocks that follow each other are in one segment.
    pub segments: Vec<DecodedSegment>,
}

fn round_up(value: u64, unit: u64) -> u64 {
    value.div_ceil(unit).saturating_mul(unit)
}

const PAYLOAD: u64 = PAYLOAD_SIZE as u64;

fn push_word(file: &mut Vec<u8>, word: u32) {
    file.extend_from_slice(&word.to_le_bytes());
}

/// Writes the segments as a UF2 file for the family `family`.
///
/// Every block holds 256 bytes at an address that is a multiple of 256. The end of the last block
/// of a segment is filled with `0xFF`, the byte of an erased flash. The segments must be in
/// ascending order and must not overlap once rounded up to 256 bytes. Empty segments are skipped.
pub fn encode(segments: &[Segment<'_>], family: u32) -> Result<Vec<u8>, Uf2Error> {
    let mut blocks: u64 = 0;
    let mut previous_end: u64 = 0;
    for segment in segments.iter().filter(|segment| !segment.data.is_empty()) {
        if segment.address % PAYLOAD != 0 {
            return Err(Uf2Error::MisalignedSegment {
                address: segment.address,
            });
        }
        let length = u64::try_from(segment.data.len()).unwrap_or(u64::MAX);
        let end = round_up(segment.address.saturating_add(length), PAYLOAD);
        if end > 1 << 32 {
            return Err(Uf2Error::OutsideAddressSpace { end });
        }
        if segment.address < previous_end {
            return Err(Uf2Error::OverlappingSegments {
                address: segment.address,
                previous_end,
            });
        }
        previous_end = end;
        blocks += (end - segment.address) / PAYLOAD;
    }
    if blocks == 0 {
        return Err(Uf2Error::Empty);
    }
    let size = blocks * BLOCK_SIZE as u64;
    let out_of_memory = || Uf2Error::OutOfMemory { size };
    let mut file = Vec::new();
    file.try_reserve_exact(usize::try_from(size).map_err(|_| out_of_memory())?)
        .map_err(|_| out_of_memory())?;
    // At most 2^24 blocks: the addresses end at 4 GiB.
    let total = u32::try_from(blocks).map_err(|_| out_of_memory())?;
    let mut number: u32 = 0;
    for segment in segments.iter().filter(|segment| !segment.data.is_empty()) {
        for (index, chunk) in segment.data.chunks(PAYLOAD_SIZE).enumerate() {
            // The address fits 32 bits: `end` was checked above.
            let address = segment
                .address
                .saturating_add(u64::try_from(index * PAYLOAD_SIZE).unwrap_or(u64::MAX));
            push_word(&mut file, FIRST_MAGIC);
            push_word(&mut file, SECOND_MAGIC);
            push_word(&mut file, FLAG_FAMILY_IDENTIFIER);
            push_word(&mut file, u32::try_from(address).unwrap_or(u32::MAX));
            push_word(&mut file, PAYLOAD_SIZE as u32);
            push_word(&mut file, number);
            push_word(&mut file, total);
            push_word(&mut file, family);
            file.extend_from_slice(chunk);
            file.resize(file.len() + (PAYLOAD_SIZE - chunk.len()), ERASED);
            file.resize(file.len() + (MAXIMUM_PAYLOAD_SIZE - PAYLOAD_SIZE), 0);
            push_word(&mut file, FINAL_MAGIC);
            number += 1;
        }
    }
    Ok(file)
}

/// The eight words of the header of a block.
fn header(block: &[u8]) -> [u32; 8] {
    let mut words = [0u32; 8];
    for (word, bytes) in words.iter_mut().zip(block.as_chunks::<4>().0) {
        *word = u32::from_le_bytes(*bytes);
    }
    words
}

/// Whether `block` has the three magic numbers of a UF2 block.
fn has_magic(block: &[u8]) -> bool {
    let [first, second, ..] = header(block);
    let last = block
        .get(BLOCK_SIZE - 4..BLOCK_SIZE)
        .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
        .map(u32::from_le_bytes);
    first == FIRST_MAGIC && second == SECOND_MAGIC && last == Some(FINAL_MAGIC)
}

/// Whether `bytes` start with a UF2 block: both magic numbers at the start of the first 512 bytes
/// and the final magic number at their end. The content decides, not the name of the file.
pub fn is_uf2(bytes: &[u8]) -> bool {
    bytes.get(..BLOCK_SIZE).is_some_and(has_magic)
}

/// How many different families a file may have: a real file has one, and the list that names them
/// must not grow with an input that gives every block another family.
const MAXIMUM_FAMILIES: usize = 64;

/// A block that is kept: where it goes and where its data is in the file.
struct Kept {
    address: u32,
    /// The offset of the data in the file.
    start: usize,
    length: usize,
}

/// Reads a UF2 file.
///
/// With `family`, the blocks of other families are skipped, as a bootloader does. A block that
/// names no family counts for every family. Without it, the file must have blocks for one
/// family at most. Blocks that have the flag "not main flash" are skipped. The blocks are put in
/// ascending address order. Two blocks may repeat the same data at the same address; any other
/// overlap is an error.
pub fn decode(bytes: &[u8], family: Option<u32>) -> Result<Decoded, Uf2Error> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(BLOCK_SIZE) {
        return Err(Uf2Error::InvalidLength {
            length: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        });
    }
    let mut kept: Vec<(Kept, Option<u32>)> = Vec::new();
    for (index, block) in bytes.as_chunks::<BLOCK_SIZE>().0.iter().enumerate() {
        let invalid = |reason| Uf2Error::InvalidBlock {
            block: u64::try_from(index).unwrap_or(u64::MAX),
            reason,
        };
        if !has_magic(block) {
            return Err(invalid("the magic numbers are wrong"));
        }
        let [_, _, flags, address, length, _, _, last] = header(block);
        if flags & FLAG_FILE_CONTAINER != 0 {
            return Err(invalid("a file container is not an image"));
        }
        if flags & FLAG_NOT_MAIN_FLASH != 0 {
            continue;
        }
        let length = usize::try_from(length).unwrap_or(usize::MAX);
        if length == 0 || length > MAXIMUM_PAYLOAD_SIZE {
            return Err(invalid("the size of the data is 0 or more than 476 bytes"));
        }
        if flags & FLAG_EXTENSION_TAGS != 0 && first_tag(block, length) == Some(RP2_IGNORE_BLOCK) {
            continue;
        }
        let block_family = (flags & FLAG_FAMILY_IDENTIFIER != 0).then_some(last);
        if let (Some(wanted), Some(found)) = (family, block_family)
            && wanted != found
        {
            continue;
        }
        // The list grows with the input: its allocation can fail.
        kept.try_reserve(1).map_err(|_| Uf2Error::OutOfMemory {
            size: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        })?;
        kept.push((
            Kept {
                address,
                start: index * BLOCK_SIZE + 32,
                length,
            },
            block_family,
        ));
    }
    let mut families: Vec<u32> = Vec::new();
    for family in kept.iter().filter_map(|(_, family)| *family) {
        if !families.contains(&family) {
            if families.len() >= MAXIMUM_FAMILIES {
                return Err(Uf2Error::TooManyFamilies {
                    limit: MAXIMUM_FAMILIES,
                });
            }
            families.try_reserve(1).map_err(|_| Uf2Error::OutOfMemory {
                size: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            })?;
            families.push(family);
        }
    }
    let chosen = match (family, families.as_slice()) {
        (Some(wanted), _) => {
            if kept.is_empty() {
                return Err(Uf2Error::NoBlockForFamily {
                    family: wanted,
                    found: self::families(bytes),
                });
            }
            families.first().copied()
        }
        (None, []) => None,
        (None, [only]) => Some(*only),
        (None, _) => return Err(Uf2Error::SeveralFamilies { families }),
    };
    if kept.is_empty() {
        return Err(Uf2Error::Empty);
    }
    kept.sort_by_key(|(block, _)| block.address);
    let data = |block: &Kept| bytes.get(block.start..block.start + block.length);
    let mut segments: Vec<DecodedSegment> = Vec::new();
    // The block that was kept last: its address, its end and its data.
    let mut last: Option<(u64, u64, &[u8])> = None;
    for (block, _) in &kept {
        let Some(payload) = data(block) else {
            return Err(Uf2Error::InvalidLength {
                length: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            });
        };
        let address = u64::from(block.address);
        let end = address + u64::try_from(block.length).unwrap_or(u64::MAX);
        if let Some((last_address, last_end, last_payload)) = last
            && address < last_end
        {
            if address == last_address && payload == last_payload {
                continue;
            }
            return Err(Uf2Error::ConflictingBlocks { address });
        }
        last = Some((address, end, payload));
        let out_of_memory = || Uf2Error::OutOfMemory {
            size: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        };
        match segments.last_mut() {
            Some(segment)
                if segment.address + u64::try_from(segment.data.len()).unwrap_or(u64::MAX)
                    == address =>
            {
                segment
                    .data
                    .try_reserve(payload.len())
                    .map_err(|_| out_of_memory())?;
                segment.data.extend_from_slice(payload);
            }
            _ => {
                let mut copy = Vec::new();
                copy.try_reserve_exact(payload.len())
                    .map_err(|_| out_of_memory())?;
                copy.extend_from_slice(payload);
                segments.push(DecodedSegment {
                    address,
                    data: copy,
                });
            }
        }
    }
    Ok(Decoded {
        family: chosen,
        segments,
    })
}

/// The first extension tag of `block`, whose data has `length` bytes: the word after the data, on
/// a multiple of 4 bytes.
fn first_tag(block: &[u8; BLOCK_SIZE], length: usize) -> Option<u32> {
    let start = 32usize.checked_add(length.checked_next_multiple_of(4)?)?;
    let word = block.get(start..start.checked_add(4)?)?;
    Some(u32::from_le_bytes(word.try_into().ok()?))
}

/// The families that the blocks of `bytes` name, in file order, at most 8. The blocks of the
/// family `absolute` that the files for the RP2350 hold for its erratum E10 count.
pub fn families(bytes: &[u8]) -> Vec<u32> {
    let mut families = Vec::new();
    for block in bytes
        .as_chunks::<BLOCK_SIZE>()
        .0
        .iter()
        .filter(|block| has_magic(*block))
    {
        let [_, _, flags, _, _, _, _, last] = header(block);
        if flags & FLAG_FAMILY_IDENTIFIER != 0
            && !families.contains(&last)
            && families.len() < 8
            && families.try_reserve(1).is_ok()
        {
            families.push(last);
        }
    }
    families
}
