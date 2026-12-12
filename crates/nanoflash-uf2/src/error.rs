//! The errors of the UF2 format.
//!
//! The messages are long, and every WebAssembly module of the browser package has a size limit:
//! the text is here, and the library error `nanoflash::Error::Uf2` only carries it.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

/// What can go wrong when a UF2 file is written or read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Uf2Error {
    /// There is no data: a UF2 file needs at least one block that holds some.
    Empty,
    /// A segment starts at an address that is not a multiple of the payload size.
    MisalignedSegment {
        /// The address of the segment.
        address: u64,
    },
    /// A segment ends after the last address that a block can carry.
    OutsideAddressSpace {
        /// The address after the last byte of the segment, rounded up to the payload size.
        end: u64,
    },
    /// A segment starts before the end of the segment that precedes it, or the segments are not
    /// in ascending order.
    OverlappingSegments {
        /// The address of the segment.
        address: u64,
        /// The address after the last byte of the previous segment, rounded up to the payload
        /// size.
        previous_end: u64,
    },
    /// There is not enough memory for the file.
    OutOfMemory {
        /// The number of bytes that the allocation needed.
        size: u64,
    },
    /// The size of the file is not a multiple of the size of a block, or the file is empty.
    InvalidLength {
        /// The size of the file in bytes.
        length: u64,
    },
    /// A block is not valid.
    InvalidBlock {
        /// The number of the block in the file, from 0.
        block: u64,
        /// What is wrong.
        reason: &'static str,
    },
    /// Two blocks cover the same addresses with different data.
    ConflictingBlocks {
        /// The address of the second block.
        address: u64,
    },
    /// The file has blocks for several families and the caller did not choose one.
    SeveralFamilies {
        /// The identifiers of the families, in the order of the first block of each.
        families: Vec<u32>,
    },
    /// The file has blocks for more families than the reader accepts.
    TooManyFamilies {
        /// The most families that a file may have.
        limit: usize,
    },
    /// The file has no block for the family.
    NoBlockForFamily {
        /// The identifier of the family.
        family: u32,
        /// The identifiers of the families that the file has blocks for.
        found: Vec<u32>,
    },
    /// The text is not the information file of a UF2 bootloader.
    InvalidInformation {
        /// What is wrong.
        reason: &'static str,
    },
    /// The volume failed.
    Volume {
        /// What failed.
        message: String,
    },
    /// The volume took every byte of a file and the flush failed. The bootloader that restarts
    /// when it has the last block makes the drive leave during the flush, so this error can mean
    /// that the file was complete.
    Flush {
        /// What failed.
        message: String,
    },
    /// No UF2 volume appeared in time.
    NoVolume {
        /// How long the search waited, in milliseconds.
        waited_milliseconds: u64,
    },
    /// Several UF2 volumes are present: the caller must say which one to use.
    SeveralVolumes {
        /// The names of the volumes, such as their paths.
        names: Vec<String>,
    },
}

/// The identifiers of families as `0x...`, separated by commas.
fn write_families(formatter: &mut fmt::Formatter<'_>, families: &[u32]) -> fmt::Result {
    for (index, family) in families.iter().enumerate() {
        if index > 0 {
            formatter.write_str(", ")?;
        }
        write!(formatter, "0x{family:08x}")?;
    }
    Ok(())
}

impl fmt::Display for Uf2Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Uf2Error::Empty => formatter
                .write_str("the UF2 file has no data: it needs at least one block that holds some"),
            Uf2Error::MisalignedSegment { address } => write!(
                formatter,
                "a UF2 block holds 256 bytes at an address that is a multiple of 256: the data at 0x{address:x} does not start on one"
            ),
            Uf2Error::OutsideAddressSpace { end } => write!(
                formatter,
                "the data ends at 0x{end:x}, after the 4 GiB that the 32-bit address of a UF2 block can reach"
            ),
            Uf2Error::OverlappingSegments {
                address,
                previous_end,
            } => write!(
                formatter,
                "the data at 0x{address:x} starts before 0x{previous_end:x}, where the previous data ends once rounded up to a block of 256 bytes"
            ),
            Uf2Error::OutOfMemory { size } => write!(
                formatter,
                "there is not enough memory for the {size} bytes of the UF2 file"
            ),
            Uf2Error::InvalidLength { length } => write!(
                formatter,
                "the UF2 file has {length} bytes: it must hold at least one block, and its size must be a multiple of 512"
            ),
            Uf2Error::InvalidBlock { block, reason } => {
                write!(
                    formatter,
                    "block {block} of the UF2 file is invalid: {reason}"
                )
            }
            Uf2Error::ConflictingBlocks { address } => write!(
                formatter,
                "two blocks of the UF2 file cover the address 0x{address:x} with different data"
            ),
            Uf2Error::SeveralFamilies { families } => {
                formatter.write_str("the UF2 file has blocks for several families (")?;
                write_families(formatter, families)?;
                formatter.write_str("): name the family of the chip")
            }
            Uf2Error::TooManyFamilies { limit } => write!(
                formatter,
                "the UF2 file has blocks for more than {limit} different families"
            ),
            Uf2Error::NoBlockForFamily { family, found } => {
                write!(
                    formatter,
                    "the UF2 file has no block for the family 0x{family:08x}"
                )?;
                if found.is_empty() {
                    formatter.write_str(", and no block that names a family")
                } else {
                    formatter.write_str(", only for the families ")?;
                    write_families(formatter, found)
                }
            }
            Uf2Error::InvalidInformation { reason } => write!(
                formatter,
                "the file INFO_UF2.TXT is not the information file of a UF2 bootloader: {reason}"
            ),
            Uf2Error::Volume { message } | Uf2Error::Flush { message } => {
                formatter.write_str(message)
            }
            Uf2Error::NoVolume {
                waited_milliseconds,
            } => write!(
                formatter,
                "no UF2 volume appeared within {waited_milliseconds} ms: put the board in its UF2 bootloader (press the reset button twice, or hold BOOTSEL while you plug the board in), mount its drive if the system does not, or give the volume"
            ),
            Uf2Error::SeveralVolumes { names } => {
                formatter.write_str("several UF2 volumes are present, so give the one to use:")?;
                for (index, name) in names.iter().enumerate() {
                    formatter.write_str(if index == 0 { " " } else { ", " })?;
                    formatter.write_str(name)?;
                }
                Ok(())
            }
        }
    }
}

impl core::error::Error for Uf2Error {}
