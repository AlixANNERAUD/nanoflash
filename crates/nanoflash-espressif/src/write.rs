//! Erasing, writing compressed, verifying by MD5 and resetting into the application, through
//! the ROM loader. No `FLASH_DEFL_END` is sent: it would leave the loader before verification.
//!
//! The ESP32 is written uncompressed (`FLASH_BEGIN`, `FLASH_DATA`): its ROM loader programs a
//! whole 32 KiB inflate window from the offset of every compressed image, writing zeros over
//! up to 32 KiB of flash after it that was never erased (seen in Espressif's QEMU, whose
//! ESP32-C3 ROM writes only the image). espflash also writes uncompressed through the ROM.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

use md5::{Digest, Md5};
use miniz_oxide::deflate::compress_to_vec_zlib;
use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush};

use super::chip::{ESP32_EFUSE_BLOCK0, ESP32_FLASH_ENCRYPTION_COUNTER};
use super::command::{self, opcode, words};
use super::{Chip, EspressifBackend, reset};
use nanoflash_backend::backend::{
    Backend, ChipInformation, Progress, ProgressEvent, ReadSink, Region, Segment, Stage,
};
use nanoflash_backend::error::Error;
use nanoflash_layout::manifest::Protocol;
use nanoflash_layout::transport::{Duration, PortProvider};

/// The size of the blocks `FLASH_BEGIN` and `FLASH_DEFL_DATA` announce.
const BLOCK_SIZE: u32 = 0x400;
/// The ROM loader erases whole sectors.
const SECTOR_SIZE: u32 = 0x1000;
/// The shortest timeout of the commands whose time grows with their size.
const MINIMUM_TIMEOUT: Duration = Duration::from_secs(10);
/// Seconds per 1 000 000 bytes: erasing, writing a block and computing an MD5 digest.
const ERASE_SECONDS_PER_MEGABYTE: u64 = 30;
const WRITE_SECONDS_PER_MEGABYTE: u64 = 40;
const MD5_SECONDS_PER_MEGABYTE: u64 = 8;
/// The zlib level: the best compression, since the link is slower than the compressor.
const COMPRESSION_LEVEL: u8 = 9;
/// `FLASH_END` with 1: do not reboot, run the application.
const RUN_APPLICATION: u32 = 1;

/// A timeout that grows with `size`, never under ten seconds.
fn scaled_timeout(seconds_per_megabyte: u64, size: u32) -> Duration {
    let milliseconds =
        u64::from(size).saturating_mul(seconds_per_megabyte.saturating_mul(1000)) / 1_000_000;
    Duration::from_millis(milliseconds).max(MINIMUM_TIMEOUT)
}

/// The bytes each `BLOCK_SIZE` block of the zlib stream `compressed` inflates to, as the ROM
/// loader inflates it block by block; `None` when the stream does not inflate.
fn inflated_sizes(compressed: &[u8]) -> Option<Vec<u32>> {
    let mut state = InflateState::new_boxed(DataFormat::Zlib);
    let mut output = alloc::vec![0_u8; 0x8000];
    let mut sizes = Vec::new();
    for block in compressed.chunks(BLOCK_SIZE as usize) {
        let mut input = block;
        let mut inflated: u32 = 0;
        // Every pass consumes input or produces output, both finite; a pass doing neither ends
        // the block.
        loop {
            let result = inflate(&mut state, input, &mut output, MZFlush::None);
            if let Err(error) = result.status
                && error != MZError::Buf
            {
                return None;
            }
            input = input.get(result.bytes_consumed..)?;
            inflated = inflated.checked_add(u32::try_from(result.bytes_written).ok()?)?;
            if result.bytes_consumed == 0 && result.bytes_written == 0 {
                break;
            }
        }
        sizes.push(inflated);
    }
    Some(sizes)
}

/// A segment checked against what the protocol can carry.
struct Checked<'a> {
    label: &'a str,
    offset: u32,
    data: &'a [u8],
    /// The length of the data padded to a multiple of four bytes.
    padded_length: u32,
    /// The padded length rounded up to whole sectors.
    erase_size: u32,
}

impl Checked<'_> {
    /// The data padded with `0xFF` to a multiple of four bytes.
    fn padded(&self) -> Vec<u8> {
        let mut padded = self.data.to_vec();
        padded.resize(self.padded_length as usize, 0xFF);
        padded
    }
}

pub(super) fn out_of_range(label: &str, what: &str, value: u64) -> Error {
    Error::OutOfRange {
        what: format!("{label} {what}"),
        value,
    }
}

fn check<'a>(segment: &Segment<'a>) -> Result<Checked<'a>, Error> {
    let offset = u32::try_from(segment.offset)
        .map_err(|_| out_of_range(segment.label, "offset", segment.offset))?;
    let length = segment.data.len() as u64;
    let too_large = || out_of_range(segment.label, "size", length);
    let padded_length = u32::try_from(length)
        .ok()
        .and_then(|length| length.checked_next_multiple_of(4))
        .ok_or_else(too_large)?;
    let erase_size = padded_length
        .checked_next_multiple_of(SECTOR_SIZE)
        .ok_or_else(too_large)?;
    Ok(Checked {
        label: segment.label,
        offset,
        data: segment.data,
        padded_length,
        erase_size,
    })
}

/// Checks every segment before any is sent, so a bad one leaves the flash untouched.
fn check_all<'a>(segments: &[Segment<'a>]) -> Result<Vec<Checked<'a>>, Error> {
    segments.iter().map(check).collect()
}

pub(super) fn hexadecimal(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len().saturating_mul(2));
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

impl<P: PortProvider> EspressifBackend<'_, P> {
    /// Whether `FLASH_BEGIN` and `FLASH_DEFL_BEGIN` carry the encryption word. Before a
    /// connection the chip is unknown: every chip but the ESP32 carries it.
    fn encryption_word(&self) -> bool {
        self.chip.is_none_or(|chip| chip.has_encryption_word())
    }

    /// Whether images are written compressed: on every chip but the ESP32, see the module
    /// documentation.
    fn compressed(&self) -> bool {
        self.chip != Some(Chip::Esp32)
    }

    async fn write_segment(
        &mut self,
        segment: &Checked<'_>,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        if !self.compressed() {
            return self.write_segment_uncompressed(segment, progress).await;
        }
        let padded = segment.padded();
        let compressed = compress_to_vec_zlib(&padded, COMPRESSION_LEVEL);
        let blocks = u32::try_from(compressed.len().div_ceil(BLOCK_SIZE as usize))
            .map_err(|_| out_of_range("compressed image", "size", compressed.len() as u64))?;
        let begin = command::begin_data(
            segment.erase_size,
            blocks,
            BLOCK_SIZE,
            segment.offset,
            self.encryption_word(),
        );
        self.command_with(
            opcode::FLASH_DEFL_BEGIN,
            &begin,
            0,
            scaled_timeout(ERASE_SECONDS_PER_MEGABYTE, segment.erase_size),
        )
        .await?;
        // Each block is written once inflated: its timeout grows with what it inflates to, as in
        // espflash. A stream that does not inflate here keeps the timeout of the whole image.
        let inflated = inflated_sizes(&compressed).unwrap_or_default();
        let total = segment.data.len() as u64;
        for (sequence, chunk) in (0_u32..).zip(compressed.chunks(BLOCK_SIZE as usize)) {
            let size = inflated
                .get(sequence as usize)
                .copied()
                .unwrap_or(segment.padded_length);
            let timeout = scaled_timeout(WRITE_SECONDS_PER_MEGABYTE, size);
            let (payload, checksum) = command::block(chunk, sequence);
            self.command_with(opcode::FLASH_DEFL_DATA, &payload, checksum, timeout)
                .await?;
            let done = total
                .saturating_mul(u64::from(sequence).saturating_add(1))
                .checked_div(u64::from(blocks))
                .unwrap_or(total);
            progress.report(ProgressEvent {
                stage: Stage::Writing,
                offset: u64::from(segment.offset),
                done,
                total,
            });
        }
        Ok(())
    }

    /// Writes `segment` with `FLASH_BEGIN` and `FLASH_DATA`, in blocks padded with `0xFF`.
    async fn write_segment_uncompressed(
        &mut self,
        segment: &Checked<'_>,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        let padded = segment.padded();
        let blocks = segment.padded_length.div_ceil(BLOCK_SIZE);
        let begin = command::begin_data(
            segment.erase_size,
            blocks,
            BLOCK_SIZE,
            segment.offset,
            self.encryption_word(),
        );
        self.command_with(
            opcode::FLASH_BEGIN,
            &begin,
            0,
            scaled_timeout(ERASE_SECONDS_PER_MEGABYTE, segment.erase_size),
        )
        .await?;
        let timeout = scaled_timeout(WRITE_SECONDS_PER_MEGABYTE, BLOCK_SIZE);
        let total = segment.data.len() as u64;
        for (sequence, chunk) in (0_u32..).zip(padded.chunks(BLOCK_SIZE as usize)) {
            let mut block = chunk.to_vec();
            block.resize(BLOCK_SIZE as usize, 0xFF);
            let (payload, checksum) = command::block(&block, sequence);
            self.command_with(opcode::FLASH_DATA, &payload, checksum, timeout)
                .await?;
            let done = total
                .saturating_mul(u64::from(sequence).saturating_add(1))
                .checked_div(u64::from(blocks))
                .unwrap_or(total);
            progress.report(ProgressEvent {
                stage: Stage::Writing,
                offset: u64::from(segment.offset),
                done,
                total,
            });
        }
        Ok(())
    }

    /// The MD5 digest that the board computes over `size` bytes of its flash at `offset`
    /// (`SPI_FLASH_MD5`).
    pub(super) async fn flash_md5(&mut self, offset: u32, size: u32) -> Result<[u8; 16], Error> {
        let response = self
            .command_with(
                opcode::SPI_FLASH_MD5,
                &words(&[offset, size, 0, 0]),
                0,
                scaled_timeout(MD5_SECONDS_PER_MEGABYTE, size),
            )
            .await?;
        command::parse_md5(&response.data).ok_or_else(|| Error::InvalidResponse {
            command: command::name(opcode::SPI_FLASH_MD5),
            message: format!(
                "expected 32 hexadecimal digits, got {} bytes",
                response.data.len()
            ),
        })
    }

    /// Compares the MD5 digest of `data` with the one that the board computes over the same
    /// bytes of its flash at `offset`: `None` when they are equal, else the two digests in
    /// hexadecimal, that of `data` first.
    async fn md5_difference(
        &mut self,
        offset: u32,
        data: &[u8],
    ) -> Result<Option<(String, String)>, Error> {
        let size = u32::try_from(data.len())
            .map_err(|_| out_of_range("comparison", "size", data.len() as u64))?;
        let computed = self.flash_md5(offset, size).await?;
        let expected = Md5::digest(data);
        Ok((expected.as_slice() != computed)
            .then(|| (hexadecimal(&expected), hexadecimal(&computed))))
    }

    /// Compares the partition table on the chip at `offset` with `expected`, its bytes, over the
    /// length of `expected`, which must be a multiple of four. It sends no command that erases or
    /// writes the flash.
    ///
    /// # Errors
    ///
    /// [`Error::WrongPartitionTable`] when the flash holds other bytes, and
    /// [`Error::PartitionTableUnreadable`] when the flash cannot be compared: secure download
    /// mode, flash encryption, no byte, a region past the end of the flash, or a ROM loader that
    /// refuses or gives no usable answer. A failure of the port is returned as it is.
    pub async fn check_partition_table(
        &mut self,
        offset: u64,
        expected: &[u8],
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        // Without it, only the builds with a stub report something here.
        let _ = &progress;
        let Some(chip) = self.chip else {
            return Err(Error::NotConnected {
                protocol: Protocol::Espressif,
            });
        };
        let size = expected.len() as u64;
        let unreadable = |reason: String| Error::PartitionTableUnreadable { offset, reason };
        // What the loader refuses or cannot say is not a comparison, and never an equal one.
        let classify = |error: Error| match error {
            Error::Rom { .. } | Error::Stub { .. } | Error::InvalidResponse { .. } => {
                unreadable(format!("{error}"))
            }
            other => other,
        };
        // The digest of no byte, or of bytes past the end of the flash, says nothing.
        let address = u32::try_from(offset).ok().filter(|_| {
            size != 0
                && self
                    .flash_size
                    .is_none_or(|flash_size| offset.saturating_add(size) <= flash_size)
        });
        let Some(address) = address else {
            return Err(unreadable("it is not in the flash".into()));
        };
        let refusal = if self.secure_download_mode {
            Some("the chip is in secure download mode")
        } else {
            #[cfg(any(test, feature = "stub"))]
            self.return_to_rom(progress).await?;
            self.flash_is_encrypted(chip)
                .await
                .map_err(classify)?
                .then_some("flash encryption is on")
        };
        if let Some(refusal) = refusal {
            return Err(unreadable(refusal.into()));
        }
        match self
            .md5_difference(address, expected)
            .await
            .map_err(classify)?
        {
            None => Ok(()),
            Some(_) => Err(Error::WrongPartitionTable { offset }),
        }
    }

    /// Whether flash encryption is on. A chip other than the ESP32 told it in
    /// `GET_SECURITY_INFO`; one that did not is taken as not encrypted, because the digest of
    /// encrypted bytes is never that of the expected table.
    async fn flash_is_encrypted(&mut self, chip: Chip) -> Result<bool, Error> {
        match self.flash_encrypted {
            Some(encrypted) => Ok(encrypted),
            None if chip == Chip::Esp32 => {
                let register = self.read_register(ESP32_EFUSE_BLOCK0).await?;
                Ok((register & ESP32_FLASH_ENCRYPTION_COUNTER).count_ones() % 2 == 1)
            }
            None => Ok(false),
        }
    }

    async fn verify_segment(
        &mut self,
        segment: &Checked<'_>,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        let total = segment.data.len() as u64;
        let mut report = |done| {
            progress.report(ProgressEvent {
                stage: Stage::Verifying,
                offset: u64::from(segment.offset),
                done,
                total,
            });
        };
        report(0);
        if let Some((expected, actual)) = self
            .md5_difference(segment.offset, &segment.padded())
            .await?
        {
            return Err(Error::VerificationFailed {
                label: segment.label.into(),
                offset: u64::from(segment.offset),
                size: u64::from(segment.padded_length),
                expected,
                actual,
                checksum: "MD5",
            });
        }
        report(total);
        Ok(())
    }

    /// Starts the application from the ROM loader: an empty `FLASH_BEGIN`, then `FLASH_END`
    /// asking to run the application, which the loader does not answer.
    async fn soft_reset(&mut self) -> Result<(), Error> {
        let begin = command::begin_data(0, 0, BLOCK_SIZE, 0, self.encryption_word());
        self.command_with(opcode::FLASH_BEGIN, &begin, 0, MINIMUM_TIMEOUT)
            .await?;
        self.send(opcode::FLASH_END, &words(&[RUN_APPLICATION]), 0)
            .await
    }
}

impl<P: PortProvider> Backend for EspressifBackend<'_, P> {
    async fn connect(&mut self) -> Result<ChipInformation, Error> {
        // The orchestration reports `Connecting` itself.
        EspressifBackend::connect(self, &mut ()).await
    }

    async fn erase(&mut self, region: Region, progress: &mut dyn Progress) -> Result<(), Error> {
        // One FLASH_BEGIN erases the whole region: there is nothing to report in between.
        let _ = progress;
        let offset = u32::try_from(region.offset)
            .map_err(|_| out_of_range("erase", "offset", region.offset))?;
        let size = u32::try_from(region.size)
            .ok()
            .and_then(|size| size.checked_next_multiple_of(SECTOR_SIZE))
            .ok_or_else(|| out_of_range("erase", "size", region.size))?;
        // The ROM loader erases: a flasher stub from an earlier read makes way for it.
        #[cfg(any(test, feature = "stub"))]
        self.return_to_rom(progress).await?;
        let begin = command::begin_data(size, 0, BLOCK_SIZE, offset, self.encryption_word());
        self.command_with(
            opcode::FLASH_BEGIN,
            &begin,
            0,
            scaled_timeout(ERASE_SECONDS_PER_MEGABYTE, size),
        )
        .await?;
        Ok(())
    }

    async fn write(
        &mut self,
        segments: &[Segment<'_>],
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        let segments = check_all(segments)?;
        #[cfg(any(test, feature = "stub"))]
        self.return_to_rom(progress).await?;
        for segment in segments {
            self.write_segment(&segment, progress).await?;
        }
        Ok(())
    }

    async fn verify(
        &mut self,
        segments: &[Segment<'_>],
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        let segments = check_all(segments)?;
        #[cfg(any(test, feature = "stub"))]
        self.return_to_rom(progress).await?;
        for segment in segments {
            self.verify_segment(&segment, progress).await?;
        }
        Ok(())
    }

    async fn read(
        &mut self,
        region: Region,
        sink: &mut dyn ReadSink,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        self.read_flash(region, sink, progress).await
    }

    async fn reset_to_application(&mut self) -> Result<(), Error> {
        if reset::reset_to_application(&mut self.port, &self.reset).await? {
            // A stub does not survive the reset.
            self.stub_running = false;
        } else if self.stub_running {
            // The sequence has no lines, and the stub cannot restart the chip.
            return Err(Error::StubStillRuns);
        } else {
            self.soft_reset().await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeouts_grow_with_the_size() {
        assert_eq!(scaled_timeout(30, 0x1000), MINIMUM_TIMEOUT);
        assert_eq!(
            scaled_timeout(30, 0x80_0000),
            Duration::from_millis(251_658)
        );
        assert_eq!(
            scaled_timeout(40, u32::MAX),
            Duration::from_millis(171_798_691)
        );
    }

    #[test]
    fn blocks_inflate_to_the_whole_image() {
        let image = alloc::vec![0xFF_u8; 4 * 1024 * 1024];
        let compressed = compress_to_vec_zlib(&image, COMPRESSION_LEVEL);
        let sizes = inflated_sizes(&compressed).unwrap();
        assert_eq!(sizes.len(), compressed.len().div_ceil(BLOCK_SIZE as usize));
        assert!(sizes.len() > 1, "{sizes:?}");
        assert_eq!(
            sizes.iter().map(|&size| u64::from(size)).sum::<u64>(),
            4 * 1024 * 1024
        );
        assert!(
            sizes.iter().all(|&size| size < 4 * 1024 * 1024),
            "{sizes:?}"
        );
        assert_eq!(inflated_sizes(&[0x78, 0x9C, 0xFF, 0xFF]), None);
    }

    #[test]
    fn sizes_are_padded_and_rounded() {
        let data = [0_u8; 5];
        let checked = check(&Segment {
            label: "image",
            offset: 0x1000,
            data: &data,
        })
        .unwrap();
        assert_eq!(
            (checked.offset, checked.padded_length, checked.erase_size),
            (0x1000, 8, 0x1000)
        );
        assert_eq!(checked.padded(), [0, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF]);
    }
}
