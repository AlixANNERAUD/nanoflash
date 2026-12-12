//! Reading the flash through the ROM loader, with `READ_FLASH_SLOW`, and checking every chunk
//! with `SPI_FLASH_MD5` before it goes to the sink.
//!
//! The facts come from the host code of esptool (`read_flash_slow` in `loader.py` and in
//! `targets/esp32.py`), esp-serial-flasher (`READ_FLASH_ROM` in `private_include/protocol.h`,
//! `esp_loader_flash_read`) and espflash (`read_flash_rom`): the command, its two words and the
//! 64 bytes of its answer. They are a behaviour reference only. No code is copied.
//!
//! The ROM loader answers `READ_FLASH_SLOW` with 64 bytes whatever length the request gives, so
//! one command reads one block of 64 bytes. Every ROM loader that nanoflash supports has the
//! command, except in secure download mode. The ESP8266, whose ROM loader lacks it, is not
//! supported at all.
//!
//! SLIP has no checksum, and the answer of `READ_FLASH_SLOW` has none. So the board computes the
//! MD5 digest of each chunk of 64 KiB from its flash, the host computes the digest of the bytes
//! that it received, and a chunk that differs is read again.
//!
//! With the feature `stub`, the read goes through Espressif's flasher stub instead (see
//! `stub/read.rs`), which is faster: the stub is the default, and the option
//! [`no_stub`](crate::EspressifOptions::no_stub) turns it off. Both paths share the loop of this
//! module: they differ in the size of a chunk and in how a chunk is read and checked.

use alloc::format;
use alloc::vec::Vec;

use md5::{Digest, Md5};

use super::command::{self, opcode, words};
#[cfg(any(test, feature = "stub"))]
use super::stub::STUB_COMMAND_SIZE;
use super::write::{hexadecimal, out_of_range};
use super::{COMMAND_TIMEOUT, EspressifBackend};
use nanoflash_backend::backend::{Progress, ProgressEvent, ReadSink, Region, Stage, deliver_chunk};
use nanoflash_backend::error::Error;
use nanoflash_layout::manifest::Protocol;
use nanoflash_layout::transport::PortProvider;

/// The bytes that one `READ_FLASH_SLOW` command reads.
const BLOCK_SIZE: u32 = 64;
/// The bytes that one `SPI_FLASH_MD5` command checks.
const CHUNK_SIZE: u32 = 64 * 1024;
/// How many times a chunk whose digest differs is read again before the read stops.
const RETRIES: u8 = 3;
/// The bytes between two progress events inside a chunk.
const PROGRESS_STEP: u32 = 4096;

/// Sends progress events that never go back, also when a chunk is read again.
pub(crate) struct Reporter<'a> {
    region: Region,
    progress: &'a mut dyn Progress,
    reported: u64,
}

impl Reporter<'_> {
    /// Reports that the flash is read up to `position`. Bytes that are not checked yet never
    /// make the read look complete.
    pub(crate) fn reached(&mut self, position: u64, checked: bool) {
        let total = self.region.size;
        let mut done = position.saturating_sub(self.region.offset).min(total);
        if !checked {
            done = done.min(total.saturating_sub(1));
        }
        if done > self.reported {
            self.reported = done;
            self.progress.report(ProgressEvent {
                stage: Stage::Reading,
                offset: self.region.offset,
                done,
                total,
            });
        }
    }
}

/// The first and the end of the reads that cover `region`: multiples of four, as the ROM loader
/// reads whole words. A range that does not fit in 32 bits is refused.
fn aligned_span(region: &Region) -> Result<(u32, u32), Error> {
    let end = region
        .offset
        .checked_add(region.size)
        .ok_or_else(|| out_of_range("read", "size", region.size))?;
    let first = u32::try_from(region.offset & !3)
        .map_err(|_| out_of_range("read", "offset", region.offset))?;
    let last = end
        .checked_add(3)
        .and_then(|aligned| u32::try_from(aligned & !3).ok())
        .ok_or_else(|| out_of_range("read", "end", end))?;
    Ok((first, last))
}

impl<P: PortProvider> EspressifBackend<'_, P> {
    /// Reads `region` and hands it to `sink` chunk by chunk, in order, once the board has
    /// confirmed the chunk. The ROM loader reads whole words, so the reads start and end on
    /// multiples of four bytes, and the sink gets only the bytes of `region`.
    pub(super) async fn read_flash(
        &mut self,
        region: Region,
        sink: &mut dyn ReadSink,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        let chip = self.chip.ok_or(Error::NotConnected {
            protocol: Protocol::Espressif,
        })?;
        let end = region
            .offset
            .checked_add(region.size)
            .ok_or_else(|| out_of_range("read", "size", region.size))?;
        if self.secure_download_mode {
            return Err(Error::ReadNotSupported {
                protocol: Protocol::Espressif,
                chip: Some(chip.name().into()),
                secure_download_mode: true,
                partition: None,
                range: Some((region.offset, end)),
            });
        }
        if let Some(flash_size) = self.flash_size
            && end > flash_size
        {
            return Err(Error::ReadOutsideFlash {
                start: region.offset,
                end,
                flash_size,
            });
        }
        if region.size == 0 {
            return Ok(());
        }
        #[cfg(feature = "stub")]
        if let Some(stub) = self.stub_to_use(chip, progress) {
            // Check the whole range before the stub loads.
            aligned_span(&region)?;
            return self.read_through_stub(&stub, region, sink, progress).await;
        }
        self.read_range(region, sink, progress).await
    }

    /// Reads the range in chunks, through the ROM loader or the flasher stub that runs, and
    /// gives each checked chunk to the sink.
    pub(super) async fn read_range(
        &mut self,
        region: Region,
        sink: &mut dyn ReadSink,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        let (first, last) = aligned_span(&region)?;
        // `aligned_span` checked it.
        let end = region.offset.saturating_add(region.size);
        let mut reporter = Reporter {
            region,
            progress,
            reported: 0,
        };
        let mut start = first;
        while start < last {
            let length = last.saturating_sub(start).min(self.chunk_size());
            let data = self.read_checked(start, length, &mut reporter).await?;
            // The part of the chunk that lies in the region.
            let chunk_end = u64::from(start).saturating_add(u64::from(length));
            let from = region.offset.max(u64::from(start));
            let to = end.min(chunk_end);
            let skip = usize::try_from(from.saturating_sub(u64::from(start))).unwrap_or(usize::MAX);
            let take = usize::try_from(to.saturating_sub(from)).unwrap_or(0);
            let bytes = data
                .get(skip..)
                .and_then(|rest| rest.get(..take))
                .unwrap_or_default();
            deliver_chunk(sink, from, bytes)?;
            reporter.reached(to, true);
            start = start.saturating_add(length);
        }
        Ok(())
    }

    /// The bytes that one chunk holds: a chunk is what the board checks with one digest.
    fn chunk_size(&self) -> u32 {
        #[cfg(any(test, feature = "stub"))]
        if self.stub_running {
            return STUB_COMMAND_SIZE;
        }
        CHUNK_SIZE
    }

    /// Reads a chunk and checks it, through the program that runs on the chip.
    async fn read_checked(
        &mut self,
        offset: u32,
        length: u32,
        reporter: &mut Reporter<'_>,
    ) -> Result<Vec<u8>, Error> {
        #[cfg(any(test, feature = "stub"))]
        if self.stub_running {
            return self.read_stub_checked(offset, length, reporter).await;
        }
        self.read_rom_checked(offset, length, reporter).await
    }

    /// Reads `length` bytes at `offset`, and reads them again while the digest of the board
    /// differs, at most `RETRIES` times.
    async fn read_rom_checked(
        &mut self,
        offset: u32,
        length: u32,
        reporter: &mut Reporter<'_>,
    ) -> Result<Vec<u8>, Error> {
        let mut retries: u8 = 0;
        loop {
            let data = self.read_blocks(offset, length, reporter).await?;
            let computed = self.flash_md5(offset, length).await?;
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

    /// One `READ_FLASH_SLOW` command for each block of 64 bytes of the range.
    async fn read_blocks(
        &mut self,
        offset: u32,
        length: u32,
        reporter: &mut Reporter<'_>,
    ) -> Result<Vec<u8>, Error> {
        let mut data = Vec::new();
        data.try_reserve_exact(length as usize)
            .map_err(|_| Error::OutOfMemory {
                what: "flash read buffer".into(),
                size: u64::from(length),
            })?;
        let mut done: u32 = 0;
        while done < length {
            let count = length.saturating_sub(done).min(BLOCK_SIZE);
            let address = offset
                .checked_add(done)
                .ok_or_else(|| out_of_range("read", "offset", u64::from(offset)))?;
            let response = self
                .command_with(
                    opcode::READ_FLASH_SLOW,
                    &words(&[address, count]),
                    0,
                    COMMAND_TIMEOUT,
                )
                .await?;
            let block =
                response
                    .data
                    .get(..count as usize)
                    .ok_or_else(|| Error::InvalidResponse {
                        command: command::name(opcode::READ_FLASH_SLOW),
                        message: format!(
                            "expected {count} bytes of flash at 0x{address:x}, got {}",
                            response.data.len()
                        ),
                    })?;
            data.extend_from_slice(block);
            done = done.saturating_add(count);
            if done.is_multiple_of(PROGRESS_STEP) {
                reporter.reached(u64::from(offset).saturating_add(u64::from(done)), false);
            }
        }
        Ok(data)
    }
}
