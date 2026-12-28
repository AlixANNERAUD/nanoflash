//! The bytes of the protocol of AN3155.

use alloc::vec::Vec;

/// The byte that the bootloader finds its baud rate from.
pub(crate) const SYNC: u8 = 0x7f;
/// The bootloader accepts a command, an address or data.
pub(crate) const ACCEPTED: u8 = 0x79;
/// The bootloader refuses them.
pub(crate) const REFUSED: u8 = 0x1f;
pub(crate) const GET: u8 = 0x00;
pub(crate) const GET_ID: u8 = 0x02;
pub(crate) const READ_MEMORY: u8 = 0x11;
pub(crate) const GO: u8 = 0x21;
pub(crate) const WRITE_MEMORY: u8 = 0x31;
pub(crate) const ERASE: u8 = 0x43;
pub(crate) const EXTENDED_ERASE: u8 = 0x44;
/// The bytes of one `Read Memory` or `Write Memory` at most.
pub(crate) const BLOCK: usize = 256;
/// The pages of one erase at most: far below the 255 pages that `Erase` can name, so that the
/// progress moves and that the wait for one answer stays short.
pub(crate) const PAGES: usize = 16;

/// `bytes` and their checksum: the exclusive OR of all of them.
fn summed(mut bytes: Vec<u8>) -> Vec<u8> {
    let sum = bytes.iter().fold(0, |sum, byte| sum ^ byte);
    bytes.push(sum);
    bytes
}

/// An address, the most significant byte first.
pub(crate) fn address(address: u32) -> Vec<u8> {
    summed(address.to_be_bytes().to_vec())
}

/// The length of a read of `length` bytes, from 1 to [`BLOCK`], and its complement.
pub(crate) fn read_length(length: usize) -> [u8; 2] {
    let count = u8::try_from(length.saturating_sub(1)).unwrap_or(u8::MAX);
    [count, !count]
}

/// The data of a write of 1 to [`BLOCK`] bytes. The bootloader takes a multiple of 4 bytes: the
/// rest is `ff`, the value of the erased flash.
pub(crate) fn write_data(data: &[u8]) -> Vec<u8> {
    let length = data.len().next_multiple_of(4);
    let count = u8::try_from(length.saturating_sub(1)).unwrap_or(u8::MAX);
    let mut bytes = Vec::with_capacity(length.saturating_add(2));
    bytes.push(count);
    bytes.extend_from_slice(data);
    bytes.resize(length.saturating_add(1), 0xff);
    summed(bytes)
}

/// The 1 to [`PAGES`] pages of an erase. `Erase` names a page with one byte, and `Extended Erase`
/// with two.
pub(crate) fn erase_pages(extended: bool, pages: &[u16]) -> Vec<u8> {
    let count = u16::try_from(pages.len().saturating_sub(1)).unwrap_or(u16::MAX);
    let words = core::iter::once(count).chain(pages.iter().copied());
    summed(if extended {
        words.flat_map(u16::to_be_bytes).collect()
    } else {
        // The backend refuses a page above 255 before this command.
        words
            .map(|word| u8::try_from(word).unwrap_or(u8::MAX))
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_have_their_checksum() {
        assert_eq!(address(0x0800_0400), [8, 0, 4, 0, 0x0c]);
        assert_eq!(read_length(256), [0xff, 0x00]);
        assert_eq!(read_length(1), [0x00, 0xff]);
        assert_eq!(write_data(&[1, 2, 3, 4, 5]).len(), 10);
        assert_eq!(
            write_data(&[1, 2, 3, 4, 5]),
            [7, 1, 2, 3, 4, 5, 0xff, 0xff, 0xff, 0xf9]
        );
        assert_eq!(write_data(&[0; 256]).len(), 258);
    }

    #[test]
    fn an_erase_names_its_pages() {
        assert_eq!(erase_pages(false, &[4, 5]), [1, 4, 5, 0]);
        assert_eq!(
            erase_pages(true, &[4, 0x105]),
            [0, 1, 0, 4, 1, 5, 1 ^ 4 ^ 1 ^ 5]
        );
    }
}
