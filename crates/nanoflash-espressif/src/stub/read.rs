// The facts of the stub's `READ_FLASH` come from esptool 5.7.0 (docs/en/advanced-topics/
// serial-protocol.rst, "Reading Flash", and `read_flash` in loader.py) and from esp-flasher-stub
// v1.4.1 (src/command_handler.c: `s_read_flash` and `s_read_flash_post_process`), used as a
// behaviour reference only. No code is copied.

//! Reading the flash through the flasher stub with `READ_FLASH` (`0xd2`), and checking every
//! command with the MD5 digest that the stub sends.
//!
//! The host sends `READ_FLASH` with four words: the offset, the length, the size of a packet and
//! the number of packets in flight. The stub answers like for any command. It then sends the data
//! as raw SLIP frames of one packet, without a header, and the last frame can be shorter. After
//! each frame, the host sends a raw SLIP frame of 4 bytes: the total number of bytes that it has
//! received, in little-endian. When it has acknowledged all the data, the host receives a last
//! frame of 16 bytes: the MD5 digest of the data that the stub read.
//!
//! The stub of v1.4.1 ignores the number of packets in flight and keeps one: the transfer waits
//! for each acknowledgement. The host asks for one packet in flight, so that a stub that follows
//! the number behaves the same.

use alloc::format;
use alloc::vec::Vec;

use md5::{Digest, Md5};

use crate::command::{self, opcode, words};
use crate::read::Reporter;
use crate::write::{hexadecimal, out_of_range};
use crate::{COMMAND_TIMEOUT, EspressifBackend, slip};
use nanoflash_backend::error::Error;
use nanoflash_layout::transport::{PortProvider, SerialPort};

/// The bytes that one `READ_FLASH` command reads. The data of a command waits in memory until
/// its digest matches, so this is also the memory that a read holds.
pub(crate) const STUB_COMMAND_SIZE: u32 = 256 * 1024;
/// The bytes of flash in one frame, the most that the stub sends.
const PACKET_SIZE: u32 = 4096;
/// The packets in flight that the host asks for.
const PACKETS_IN_FLIGHT: u32 = 1;
/// The bytes in the digest of the stub.
const DIGEST_SIZE: usize = 16;
/// How many times a command whose digest differs is read again before the read stops.
const RETRIES: u8 = 3;
/// The bytes that the host reads while it waits for one frame before it gives up: a packet in
/// which SLIP escapes every byte, the two ends of the frame, and a margin.
const FRAME_BYTE_BUDGET: usize = 2 * PACKET_SIZE as usize + 64;

fn name() -> &'static str {
    command::name(opcode::READ_FLASH)
}

impl<P: PortProvider> EspressifBackend<'_, P> {
    /// Reads `length` bytes at `offset` in commands of at most 256 KiB, and reads a command again
    /// while the digest of the stub differs from the digest of the bytes received, at most
    /// `RETRIES` times. Nothing is returned before the digests match.
    pub(crate) async fn read_stub_checked(
        &mut self,
        offset: u32,
        length: u32,
        reporter: &mut Reporter<'_>,
    ) -> Result<Vec<u8>, Error> {
        let mut retries: u8 = 0;
        loop {
            let (data, computed) = self.read_command(offset, length, reporter).await?;
            let read = Md5::digest(&data);
            if read.as_slice() == computed {
                return Ok(data);
            }
            if retries >= RETRIES {
                return Err(Error::ReadChecksumMismatch {
                    offset: u64::from(offset),
                    size: u64::from(length),
                    read: hexadecimal(&read),
                    computed: hexadecimal(&computed),
                    checksum: "MD5",
                });
            }
            retries = retries.saturating_add(1);
        }
    }

    /// One `READ_FLASH` command: the data and the digest that the stub sent for it.
    async fn read_command(
        &mut self,
        offset: u32,
        length: u32,
        reporter: &mut Reporter<'_>,
    ) -> Result<(Vec<u8>, [u8; DIGEST_SIZE]), Error> {
        let mut data = Vec::new();
        data.try_reserve_exact(length as usize)
            .map_err(|_| Error::OutOfMemory {
                what: "flash read buffer".into(),
                size: u64::from(length),
            })?;
        let end = offset
            .checked_add(length)
            .ok_or_else(|| out_of_range("read", "end", u64::from(offset) + u64::from(length)))?;
        // A frame that an earlier command left must not count as data.
        self.frames.clear();
        self.command(
            opcode::READ_FLASH,
            &words(&[offset, length, PACKET_SIZE, PACKETS_IN_FLIGHT]),
        )
        .await?;
        let mut received: u32 = 0;
        while received < length {
            let expected = length.saturating_sub(received).min(PACKET_SIZE);
            let frame = self.next_frame().await?;
            // The offset of the first byte of the frame cannot overflow: the end was checked.
            let address = offset.saturating_add(received);
            if frame.len() != expected as usize {
                return Err(Error::InvalidResponse {
                    command: name(),
                    message: format!(
                        "expected a frame of {expected} bytes of flash at 0x{address:x} (the range ends at 0x{end:x}), got {} bytes",
                        frame.len()
                    ),
                });
            }
            data.extend_from_slice(&frame);
            received = received.saturating_add(expected);
            self.port
                .write(&slip::encode(&received.to_le_bytes()))
                .await?;
            reporter.reached(u64::from(offset).saturating_add(u64::from(received)), false);
        }
        let frame = self.next_frame().await?;
        let digest = <[u8; DIGEST_SIZE]>::try_from(frame.as_slice()).map_err(|_| {
            Error::InvalidResponse {
                command: name(),
                message: format!(
                    "expected the {DIGEST_SIZE} bytes of the MD5 digest after the flash at 0x{offset:x}, got {} bytes",
                    frame.len()
                ),
            }
        })?;
        Ok((data, digest))
    }

    /// The next raw frame. It gives up when the stub is silent for `COMMAND_TIMEOUT`, and when
    /// more than `FRAME_BYTE_BUDGET` bytes arrive without a frame that ends.
    async fn next_frame(&mut self) -> Result<Vec<u8>, Error> {
        let mut received: usize = 0;
        loop {
            if let Some(frame) = self.frames.pop_front() {
                return Ok(frame);
            }
            if received >= FRAME_BYTE_BUDGET {
                return Err(Error::InvalidResponse {
                    command: name(),
                    message: format!(
                        "the stub sent {received} bytes without ending a frame, more than a frame of {PACKET_SIZE} bytes needs"
                    ),
                });
            }
            let count = self.read_chunk(COMMAND_TIMEOUT).await?;
            if count == 0 {
                return Err(Error::NoResponse { command: name() });
            }
            received = received.saturating_add(count);
        }
    }
}

#[cfg(test)]
mod tests;
