//! The erase, the write, the check and the read of the flash, and the start of the application.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use nanoflash_backend::backend::{
    Progress, ProgressEvent, ReadSink, Region, Segment, Stage, deliver_chunk,
};
use nanoflash_backend::error::{Error, ErrorClass};
use nanoflash_layout::manifest::Protocol;
use nanoflash_layout::transport::{Duration, TransportError, UsbDevice};

use super::{Chip, PicobootBackend};
use crate::command::Command;
use crate::device_error;

/// The address of the flash offset 0 in the memory map of the RP2040 and of the RP2350.
pub const FLASH_BASE: u64 = 0x1000_0000;
/// The sector that `FLASH_ERASE` erases: images and erase entries start on one.
pub const SECTOR: u64 = 0x1000;
/// The flash of one chip select: all that the RP2040 addresses, and a half for the RP2350.
pub(super) const CHIP_SELECT: u64 = 16 * 1024 * 1024;
/// The flash that the RP2350 addresses: two chip selects. The boot ROM lets PICOBOOT use the first
/// one only, unless the OTP of the chip says more: see `ChipInformation::writable_to`.
pub const MAXIMUM_FLASH: u64 = 2 * CHIP_SELECT;
/// The page that `WRITE` programs, and on which a flash `READ` starts.
const PAGE: u64 = 0x100;
/// The data of one `WRITE` or `READ`.
const CHUNK: usize = 0x1000;
/// The flash of one `FLASH_ERASE`.
const ERASE_CHUNK: u64 = 0x1_0000;
/// The types of `REBOOT2` that start the application: a normal start, and the start after an
/// update of the flash at an address, which picotool also uses. When the address is the start of a
/// partition of an A/B pair, the boot ROM prefers its image to the image of the other partition.
/// Any other address, or a chip without a partition table, gives a normal start.
const REBOOT_NORMAL: u32 = 0;
const REBOOT_FLASH_UPDATE: u32 = 4;
/// The delay of `REBOOT` and of `REBOOT2` in milliseconds, the one that picotool uses.
const REBOOT_DELAY: u32 = 500;
/// The first parameter of a normal start: no partition for the diagnostics.
const NO_PARTITION: u32 = 0xffff_ffff;
/// The time after which a device that took `REBOOT` or `REBOOT2` must be gone.
const REBOOT_WAIT: Duration = Duration::from_secs(1);

pub(super) fn input_error(message: String) -> Error {
    Error::Picoboot {
        message,
        class: ErrorClass::Input,
    }
}

/// `value` rounded up to a multiple of `unit`.
fn round_up(value: u64, unit: u64) -> Result<u64, Error> {
    value
        .checked_next_multiple_of(unit)
        .ok_or_else(|| input_error(format!("0x{value:x} is too large")))
}

/// The address of a flash offset below `MAXIMUM_FLASH`.
fn address(offset: u64) -> Result<u32, Error> {
    FLASH_BASE
        .checked_add(offset)
        .and_then(|address| u32::try_from(address).ok())
        .ok_or_else(|| input_error(format!("the flash offset 0x{offset:x} has no address")))
}

/// The end of `size` bytes at `offset`, which must not pass `limit`; `what` names them in the
/// error.
fn check_end(what: &str, offset: u64, size: u64, limit: u64) -> Result<u64, Error> {
    offset
        .checked_add(size)
        .filter(|end| *end <= limit)
        .ok_or_else(|| {
            input_error(format!(
                "{what} at 0x{offset:x} ({size} bytes) passes 0x{limit:x}, the end of the flash that PICOBOOT can use"
            ))
        })
}

/// Checks that `size` bytes at `offset` start on a sector and end at or before `limit`; `what`
/// names them in the error.
pub(super) fn check_range(
    what: &str,
    offset: u64,
    size: u64,
    limit: u64,
    whole_sectors: bool,
) -> Result<u64, Error> {
    let end = check_end(what, offset, size, limit)?;
    if !offset.is_multiple_of(SECTOR) || (whole_sectors && !size.is_multiple_of(SECTOR)) {
        return Err(input_error(format!(
            "{what} covers 0x{offset:x}..0x{end:x}, and PICOBOOT erases sectors of 4 KiB: it must start{} on a multiple of 0x1000",
            if whole_sectors { " and end" } else { "" }
        )));
    }
    Ok(end)
}

/// Checks the segments of a write: each starts on a sector, and no two share a sector, because
/// the write of a segment erases its sectors whole.
pub(super) fn check_segments(segments: &[Segment<'_>], limit: u64) -> Result<(), Error> {
    let mut sectors: Vec<(u64, u64, &str)> = Vec::new();
    for segment in segments {
        let size = u64::try_from(segment.data.len()).unwrap_or(u64::MAX);
        let what = format!("the image \"{}\"", segment.label);
        let end = check_range(&what, segment.offset, size, limit, false)?;
        sectors.push((segment.offset, round_up(end, SECTOR)?, segment.label));
    }
    sectors.sort_unstable();
    for pair in sectors.windows(2) {
        if let [(_, first_end, first), (second_start, _, second)] = pair
            && second_start < first_end
        {
            return Err(input_error(format!(
                "the images \"{first}\" and \"{second}\" share the sector at 0x{:x}, and writing one erases the other",
                second_start - second_start % SECTOR
            )));
        }
    }
    Ok(())
}

impl<D: UsbDevice> PicobootBackend<D> {
    /// Erases `region`, whose offset and size are multiples of the sector, in commands of 64 KiB.
    /// It does not check that the flash is as large as the layout says: call
    /// [`PicobootBackend::check_repeat`] first, as `flash_usb` does.
    ///
    /// The boot ROM of the RP2040 does not tell that an erase failed: on this chip, the backend reads
    /// the sectors back after each command, and a byte that is not `0xFF` is an error.
    pub async fn erase(
        &mut self,
        region: Region,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        check_range("the erase", region.offset, region.size, self.limit, true)?;
        let mut done = 0;
        while done < region.size {
            let chunk = ERASE_CHUNK.min(region.size - done);
            let start = address(region.offset + done)?;
            self.command(Command::erase(start, chunk as u32), &[], &mut [])
                .await?;
            if self.chip == Chip::Rp2040 {
                self.check_erased(region.offset + done, chunk).await?;
            }
            done += chunk;
            progress.report(ProgressEvent {
                stage: Stage::Erasing,
                offset: region.offset,
                done,
                total: region.size,
            });
        }
        Ok(())
    }

    /// Checks that the `size` bytes at `offset`, whole sectors, are erased.
    async fn check_erased(&mut self, offset: u64, size: u64) -> Result<(), Error> {
        for sector in (offset..offset + size).step_by(CHUNK) {
            let mut buffer = [0u8; CHUNK];
            self.read_into(sector, &mut buffer).await?;
            if let Some(index) = buffer.iter().position(|byte| *byte != 0xff) {
                return Err(device_error(format!(
                    "the flash is not erased at 0x{:x} after the PICOBOOT command FLASH_ERASE, and the boot ROM of the RP2040 does not tell why: the flash chip can have a write protection",
                    sector + index as u64
                )));
            }
        }
        Ok(())
    }

    /// Erases the sectors of each segment, then writes it in pages. The last page is filled with
    /// `0xFF`, which leaves the flash erased after the segment. Like [`PicobootBackend::erase`], it
    /// does not check the size of the flash.
    pub async fn write(
        &mut self,
        segments: &[Segment<'_>],
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        check_segments(segments, self.limit)?;
        let updated = self.updated.take();
        for segment in segments {
            let size = segment.data.len() as u64;
            let sectors = Region {
                offset: segment.offset,
                size: round_up(size, SECTOR)?,
            };
            self.erase(sectors, progress).await?;
            let mut done = 0u64;
            for chunk in segment.data.chunks(CHUNK) {
                let mut buffer = [0xffu8; CHUNK];
                let length = round_up(chunk.len() as u64, PAGE)? as usize;
                buffer
                    .get_mut(..chunk.len())
                    .ok_or_else(|| input_error("a chunk is too large".into()))?
                    .copy_from_slice(chunk);
                let data = buffer.get(..length).unwrap_or(&buffer);
                let start = address(segment.offset + done)?;
                self.command(Command::write(start, length as u32), data, &mut [])
                    .await?;
                done += chunk.len() as u64;
                progress.report(ProgressEvent {
                    stage: Stage::Writing,
                    offset: segment.offset,
                    done,
                    total: size,
                });
            }
        }
        let written = segments.iter().map(|segment| segment.offset);
        self.updated = written.chain(updated).min();
        Ok(())
    }

    /// Reads `size` bytes at `offset`, a multiple of the page, into `buffer`.
    pub(super) async fn read_into(&mut self, offset: u64, buffer: &mut [u8]) -> Result<(), Error> {
        let start = address(offset)?;
        let size = buffer.len() as u32;
        self.command(Command::read(start, size), &[], buffer).await
    }

    /// Reads each segment back and compares it with its data.
    pub async fn verify(
        &mut self,
        segments: &[Segment<'_>],
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        check_segments(segments, self.limit)?;
        let updated = self.updated.take();
        for segment in segments {
            let mut done = 0u64;
            for chunk in segment.data.chunks(CHUNK) {
                let mut buffer = [0u8; CHUNK];
                let length = round_up(chunk.len() as u64, PAGE)? as usize;
                let read = buffer.get_mut(..length).unwrap_or(&mut []);
                self.read_into(segment.offset + done, read).await?;
                let difference = chunk.iter().zip(read.iter()).position(|(a, b)| a != b);
                if let Some(index) = difference {
                    return Err(Error::ReadBackDiffers {
                        label: segment.label.to_string(),
                        offset: segment.offset + done + index as u64,
                        expected: chunk.get(index).copied().unwrap_or(0),
                        actual: read.get(index).copied().unwrap_or(0),
                    });
                }
                done += chunk.len() as u64;
                progress.report(ProgressEvent {
                    stage: Stage::Verifying,
                    offset: segment.offset,
                    done,
                    total: segment.data.len() as u64,
                });
            }
        }
        self.updated = updated;
        Ok(())
    }

    /// Reads `region` and hands it to `sink`. A read starts on a page, so the first chunk may
    /// start before `region`; the bytes before it are not handed over.
    pub async fn read(
        &mut self,
        region: Region,
        sink: &mut dyn ReadSink,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        let end = check_end("the read", region.offset, region.size, self.limit)?;
        if region.size == 0 {
            return Ok(());
        }
        let mut position = region.offset - region.offset % PAGE;
        while position < end {
            let length = round_up((end - position).min(CHUNK as u64), PAGE)?;
            let mut buffer = [0u8; CHUNK];
            let read = buffer.get_mut(..length as usize).unwrap_or(&mut []);
            self.read_into(position, read).await?;
            let from = region.offset.max(position);
            let to = end.min(position + length);
            let part = read
                .get((from - position) as usize..(to - position) as usize)
                .unwrap_or(&[]);
            deliver_chunk(sink, from, part)?;
            position += length;
            progress.report(ProgressEvent {
                stage: Stage::Reading,
                offset: region.offset,
                done: to - region.offset,
                total: region.size,
            });
        }
        Ok(())
    }

    /// Starts the application: with `REBOOT` on the RP2040, and with `REBOOT2` on the RP2350, as an
    /// update of the flash when the session wrote it.
    ///
    /// The device leaves the bus. It may leave before the host sees the end of the command: that is
    /// not an error, but a device that still answers one second later did not start the
    /// application.
    pub async fn reset_to_application(&mut self) -> Result<(), Error> {
        let mut link = self.link.take().ok_or(Error::NotConnected {
            protocol: Protocol::Picoboot,
        })?;
        let command = match (self.chip, self.updated) {
            (Chip::Rp2040, _) => Command::reboot(REBOOT_DELAY),
            (Chip::Rp2350, Some(offset)) => {
                Command::reboot2(REBOOT_FLASH_UPDATE, REBOOT_DELAY, [address(offset)?, 0])
            }
            (Chip::Rp2350, None) => {
                Command::reboot2(REBOOT_NORMAL, REBOOT_DELAY, [NO_PARTITION, 0])
            }
        };
        let device = &mut self.device;
        let error = match link.send(device, &command, &[], &mut []).await {
            Ok(()) => match link.finish(device, &command).await {
                Ok(()) | Err(TransportError::Disconnected) => return Ok(()),
                Err(_) if link.left(device, REBOOT_WAIT).await => return Ok(()),
                Err(error) => error,
            },
            Err(TransportError::Disconnected) => {
                return Err(Error::from(TransportError::Disconnected));
            }
            Err(error) => error,
        };
        let failure = link.failure(device, &command, error).await;
        self.link = Some(link);
        Err(failure)
    }
}

#[cfg(test)]
mod tests;
