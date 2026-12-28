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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_have_their_checksum() {
        assert_eq!(address(0x0800_0400), [8, 0, 4, 0, 0x0c]);
        assert_eq!(read_length(256), [0xff, 0x00]);
        assert_eq!(read_length(1), [0x00, 0xff]);
    }
}
