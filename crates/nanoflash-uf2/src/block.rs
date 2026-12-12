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

/// The last header field is a family identifier.
const FLAG_FAMILY_IDENTIFIER: u32 = 0x0000_2000;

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
