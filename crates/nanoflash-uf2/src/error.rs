//! The errors of the UF2 format.
//!
//! The messages are long, and every WebAssembly module of the browser package has a size limit:
//! the text is here, and the library error `nanoflash::Error::Uf2` only carries it.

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
        }
    }
}

impl core::error::Error for Uf2Error {}
