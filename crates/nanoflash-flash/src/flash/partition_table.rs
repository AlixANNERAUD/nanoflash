//! The partition table that a flash expects on the chip, and what must not touch it.

use alloc::string::String;
use alloc::vec::Vec;

use super::prepare::{ImagePlacement, Prepared};
use nanoflash_backend::error::Error;
use nanoflash_layout::manifest::Protocol;

/// The unit that the flash of an Espressif chip erases: a partition table has one.
const SECTOR_SIZE: u64 = 0x1000;

/// The size of each row of a partition table: a partition, the MD5 entry or the end.
const ROW_SIZE: usize = 32;

/// The partition table that the chip must hold for a flash to go on.
///
/// With [`FlashOptions::expect_partition_table`](super::FlashOptions::expect_partition_table),
/// `flash` compares the bytes on the chip with these, after it connects and before the first erase
/// or write. It refuses a different table ([`Error::WrongPartitionTable`]) and a flash that it
/// cannot compare ([`Error::PartitionTableUnreadable`]). Only Espressif chips have such a table.
///
/// [`bytes`](Self::bytes) must be a whole table: partition rows of 32 bytes that start with
/// `AA 50`, then an MD5 entry (`EB EB`) or an end row (`FF FF`). After the MD5 entry, they end,
/// or hold more partition rows and an end row. Else a part of a table would compare equal with a
/// chip that holds another one. The flash refuses other bytes before the connection
/// ([`Error::InvalidExpectedPartitionTable`]).
///
/// The bootloader of ESP-IDF does not stop at the MD5 entry: it takes the rows after it as
/// partitions too, up to an end row. So a table that ends at its MD5 entry is compared with one
/// row of `0xFF` after it.
///
/// The flash never writes or erases the sector of the table. It refuses an image or an erase entry
/// there ([`Error::InvalidExpectedPartitionTable`]). A table that a layout generates is not such a
/// write: it must be at [`offset`](Self::offset) and hold the same entries and MD5 entry as
/// [`bytes`](Self::bytes), whatever `0xFF` bytes pad each of the two, and it is then not written.
/// When it differs, the flash is refused before the connection, except for a `detect` layout whose
/// table follows the size of the flash, and for a manifest with several candidate boards: those
/// are refused after the connection, still before the first erase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedPartitionTable {
    /// The flash offset of the table: a multiple of 4 KiB.
    pub offset: u64,
    /// The bytes of the table: at most 4 KiB, a multiple of four bytes. The `0xFF` bytes that
    /// pad it can be left out. With its padding, the table of ESP-IDF has 3 KiB.
    pub bytes: Vec<u8>,
}

impl ExpectedPartitionTable {
    /// The offset of the partition table of ESP-IDF, unless its configuration moves it.
    pub const DEFAULT_OFFSET: u64 = 0x8000;

    /// Refuses a protocol without partition tables, bytes that are no table and a flash that
    /// writes or erases the sector of the table, which the comparison promises to leave as it is.
    /// Takes out of `prepared` the table that its layout generates, once it is known to be this
    /// one. `prepared` is absent until the board is known, and `placed` says that its layout is
    /// resolved for the flash of the chip.
    pub(crate) fn check(
        &self,
        protocol: Protocol,
        erase_all: bool,
        prepared: Option<&mut Prepared>,
        placed: bool,
    ) -> Result<(), Error> {
        if protocol != Protocol::Espressif {
            return Err(unsupported());
        }
        let length = self.bytes.len();
        if self
            .end()
            .is_none_or(|end| end.max(length) as u64 > SECTOR_SIZE)
            || !length.is_multiple_of(4)
            || !self.offset.is_multiple_of(SECTOR_SIZE)
        {
            return Err(refused(
                "not a whole partition table of at most 4096 bytes, a multiple of four, at a multiple of 0x1000",
            ));
        }
        // Loops, because iterator adapters cost the WebAssembly modules about 2 KB.
        let mut written = erase_all.then_some("erase all");
        if let Some(prepared) = prepared {
            // A table that follows the flash of the chip is only known once it is placed.
            let mut known = true;
            if !placed && let Some(layout) = &prepared.layout {
                for partition in &layout.partitions {
                    known &= !(partition.grows_with_flash || partition.moves_with_flash);
                }
            }
            let mut differs = false;
            if known {
                prepared.images.retain(|image| {
                    let generated = image.placement == ImagePlacement::GeneratedTable;
                    if generated {
                        differs |= image.offset != self.offset || !self.holds(&image.bytes);
                    }
                    !generated
                });
            }
            if differs {
                return Err(refused(
                    "the partition table that the layout generates is not the expected one",
                ));
            }
            for image in &prepared.images {
                if image.placement != ImagePlacement::GeneratedTable
                    && self.touches(image.offset, image.bytes.len() as u64)
                {
                    written = Some(image.label.as_str());
                }
            }
            for entry in &prepared.erase {
                if self.touches(entry.region.offset, entry.region.size) {
                    written = Some(entry.label.as_str());
                }
            }
        }
        match written {
            Some(what) => {
                let mut reason = String::from("\"");
                reason.push_str(what);
                reason.push_str("\" writes or erases its sector: leave one of the two out");
                Err(Error::InvalidExpectedPartitionTable { reason })
            }
            None => Ok(()),
        }
    }

    /// The bytes that the chip must hold at [`offset`](Self::offset): the expected ones, and the
    /// row of `0xFF` that must follow their MD5 entry if they do not have it.
    #[cfg(any(feature = "espressif", test))]
    pub(crate) fn compared(&self) -> Vec<u8> {
        let mut bytes = self.bytes.clone();
        bytes.resize(bytes.len().max(self.end().unwrap_or_default()), 0xFF);
        bytes
    }

    /// The number of bytes from the start of the table that a comparison needs: up to the end of
    /// its end row, or of the row after its MD5 entry. `None` if the bytes are no whole table:
    /// an end row must follow the last partition row and the MD5 entry, or else the bytes must end
    /// after the MD5 entry, with `0xFF` bytes only.
    fn end(&self) -> Option<usize> {
        // The number of bytes up to the end of the present row.
        let mut length = 0;
        // The end of the table if the bytes stop here: known after the MD5 entry only.
        let mut end = None;
        let (rows, rest) = self.bytes.as_chunks::<ROW_SIZE>();
        for row in rows {
            let first = length == 0;
            length += ROW_SIZE;
            match row {
                [0xAA, 0x50, ..] => end = None,
                [0xEB, 0xEB, ..] if !first => end = Some(length + ROW_SIZE),
                [0xFF, 0xFF, ..] if !first => return Some(length),
                _ => return None,
            }
        }
        // A cut row would be compared over its first bytes only.
        if unpadded(rest).is_empty() { end } else { None }
    }

    /// Whether the expected bytes hold the table `generated`. The `0xFF` bytes that pad each of the
    /// two do not count.
    fn holds(&self, generated: &[u8]) -> bool {
        unpadded(&self.bytes) == unpadded(generated)
    }

    /// Whether erasing or writing `size` bytes at `offset` erases a part of the table sector.
    fn touches(&self, offset: u64, size: u64) -> bool {
        let start = offset - offset % SECTOR_SIZE;
        let end = offset
            .saturating_add(size)
            .checked_next_multiple_of(SECTOR_SIZE)
            .unwrap_or(u64::MAX);
        size != 0 && start < self.offset.saturating_add(SECTOR_SIZE) && self.offset < end
    }
}

/// `bytes` without the `0xFF` bytes at its end.
fn unpadded(bytes: &[u8]) -> &[u8] {
    let end = bytes.iter().rposition(|&byte| byte != 0xFF);
    bytes
        .get(..end.map_or(0, |last| last.saturating_add(1)))
        .unwrap_or_default()
}

/// The refusal of an expected partition table for a protocol that has none.
pub(crate) fn unsupported() -> Error {
    refused("only an Espressif chip has a partition table")
}

fn refused(reason: &str) -> Error {
    Error::InvalidExpectedPartitionTable {
        reason: reason.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expected(bytes: Vec<u8>) -> ExpectedPartitionTable {
        ExpectedPartitionTable {
            offset: 0x8000,
            bytes,
        }
    }

    /// The loader erases whole sectors of 4 KiB, and nanoflash only takes offsets on one.
    #[test]
    fn a_range_touches_the_table_when_it_reaches_into_its_sector() {
        let table = expected(Vec::new());
        for (offset, size, touches) in [
            (0x0, 0x8000, false),
            (0x0, 0x8001, true),
            (0x7000, 0x1000, false),
            (0x7000, 0x1001, true),
            (0x8000, 1, true),
            (0x8FFF, 1, true),
            (0x9000, 0x1000, false),
            (0x0, 0x1_0000, true),
            (0x1_0000, 0x1_0000, false),
            (0x8000, 0, false),
        ] {
            assert_eq!(
                table.touches(offset, size),
                touches,
                "{offset:#x}+{size:#x}"
            );
        }
    }

    /// A partition row, then the row of the MD5 entry, whose last byte is 0xFF.
    fn table() -> Vec<u8> {
        let mut bytes = alloc::vec![0x50; 64];
        bytes[..2].copy_from_slice(&[0xAA, 0x50]);
        bytes[32..34].copy_from_slice(&[0xEB, 0xEB]);
        bytes[63] = 0xFF;
        bytes
    }

    fn padded(mut bytes: Vec<u8>, length: usize) -> Vec<u8> {
        bytes.resize(length, 0xFF);
        bytes
    }

    #[test]
    fn a_table_differs_only_in_its_padding() {
        let generated = padded(table(), 0xC00);
        for length in [64, 96, 0xC00, 0x1000] {
            assert!(
                expected(padded(table(), length)).holds(&generated),
                "{length}"
            );
        }
        for index in [0, 40, 0xBFF] {
            let mut bytes = generated.clone();
            bytes[index] = 0;
            assert!(!expected(bytes).holds(&generated), "{index}");
        }
    }

    /// The bootloader needs an end row after the MD5 entry, so the comparison has one.
    #[test]
    fn a_table_is_compared_up_to_its_end_row() {
        assert_eq!(expected(table()).compared(), padded(table(), 96));
        assert_eq!(
            expected(padded(table(), 68)).compared(),
            padded(table(), 96)
        );
        assert_eq!(
            expected(padded(table(), 0xC00)).compared(),
            padded(table(), 0xC00)
        );
        let without_md5 = padded(table()[..32].to_vec(), 64);
        assert_eq!(expected(without_md5.clone()).compared(), without_md5);
    }

    #[test]
    fn a_part_of_a_table_has_no_end() {
        let without_end = table()[..32].to_vec();
        for bytes in [
            Vec::new(),
            alloc::vec![0xAA, 0x50, 0x01, 0x02],
            without_end.clone(),
            without_end.repeat(2),
            // Cut inside the MD5 entry and inside the end row.
            table()[..60].to_vec(),
            padded(without_end.clone(), 60),
            // No partition before the end.
            padded(Vec::new(), 0xC00),
            table()[32..].to_vec(),
            // A row that is nothing of a table.
            [without_end.clone(), alloc::vec![0; 32], table()].concat(),
            // A partition row after the MD5 entry, without an end row, and a row of zeros.
            [
                without_end.repeat(3),
                table()[32..].to_vec(),
                without_end.clone(),
            ]
            .concat(),
            [table(), alloc::vec![0; 32]].concat(),
            // A row cut after the MD5 entry.
            [table(), without_end[..4].to_vec()].concat(),
        ] {
            assert_eq!(expected(bytes.clone()).end(), None, "{bytes:02X?}");
        }
    }
}
