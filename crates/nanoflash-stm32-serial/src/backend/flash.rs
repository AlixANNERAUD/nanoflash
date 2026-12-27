//! The erase, the write, the check and the read of the flash, and the start of the application.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use nanoflash_backend::backend::{
    Backend, ChipInformation, Progress, ProgressEvent, ReadSink, Region, Segment, Stage,
    deliver_chunk,
};
use nanoflash_backend::error::{Error, ErrorClass};
use nanoflash_layout::transport::{Duration, SerialPort};

use super::{FLASH_BASE, PROTECTED, Session, Stm32SerialBackend, WRITE_TIMEOUT, refused};
use crate::chip::Page;
use crate::{command, device_error, input_error};

/// The bytes of one erase command at most, except when one page is larger.
const ERASE_CHUNK: u64 = 128 * 1024;

/// How long an erase of `size` bytes may take: 2 s, and 1 s for each 16 KiB. The data sheets give
/// at most 40 ms for a page of the STM32F1 and 4 s for a sector of 128 KiB of the STM32F4.
fn erase_timeout(size: u64) -> Duration {
    Duration::from_secs((size / 0x4000).saturating_add(2))
}

/// The address of a flash offset.
fn address(offset: u64) -> Result<u32, Error> {
    FLASH_BASE
        .checked_add(offset)
        .and_then(|address| u32::try_from(address).ok())
        .ok_or_else(|| input_error(format!("the flash offset 0x{offset:x} has no address")))
}

fn length(data: &[u8]) -> u64 {
    u64::try_from(data.len()).unwrap_or(u64::MAX)
}

impl Session {
    /// Refuses when the read protection is on.
    fn check_protection(&self) -> Result<(), Error> {
        if self.protected {
            return Err(device_error(PROTECTED.into()));
        }
        Ok(())
    }

    /// The end of the flash: its size, else the largest one that the chip can have.
    fn limit(&self) -> u64 {
        self.flash_size.unwrap_or(self.chip.maximum_flash)
    }

    /// The end of `size` bytes at `offset`, which must be in the flash. `what` names them.
    fn end(&self, what: &str, offset: u64, size: u64) -> Result<u64, Error> {
        let limit = self.limit();
        offset
            .checked_add(size)
            .filter(|end| *end <= limit)
            .ok_or_else(|| {
                input_error(format!(
                    "{what} at 0x{offset:x} ({size} bytes) passes 0x{limit:x}, the end of the flash"
                ))
            })
    }

    /// The pages of `size` bytes at `offset`, which must start on a page. With `whole`, they must
    /// end on one too.
    fn pages(&self, what: &str, offset: u64, size: u64, whole: bool) -> Result<Vec<Page>, Error> {
        let end = self.end(what, offset, size)?;
        let mut pages = Vec::new();
        let mut next = offset;
        while next < end {
            let page = self.chip.page_at(next).filter(|page| {
                page.offset == next && (!whole || page.offset.saturating_add(page.size) <= end)
            });
            let Some(page) = page else {
                return Err(input_error(format!(
                    "{what} covers 0x{offset:x}..0x{end:x}, and it must start{} on a page of the flash: the page at 0x{next:x} is 0x{:x}..0x{:x}",
                    if whole { " and end" } else { "" },
                    self.chip.page_at(next).map_or(next, |page| page.offset),
                    self.chip
                        .page_at(next)
                        .map_or(next, |page| page.offset.saturating_add(page.size)),
                )));
            };
            // `Erase` names a page with one byte.
            if !self.extended && page.number > 0xff {
                return Err(input_error(format!(
                    "{what} covers the page {}, and this bootloader erases the pages 0 to 255 only",
                    page.number
                )));
            }
            next = page.offset.saturating_add(page.size);
            pages.push(page);
        }
        Ok(pages)
    }

    /// The pages of each segment, in the order of the segments. Two segments cannot share a page:
    /// the write of one erases the other.
    fn segments(&self, segments: &[Segment<'_>]) -> Result<Vec<Vec<Page>>, Error> {
        let mut seen: Vec<(Page, &str)> = Vec::new();
        let mut all = Vec::new();
        for segment in segments {
            let what = format!("the image \"{}\"", segment.label);
            let pages = self.pages(&what, segment.offset, length(segment.data), false)?;
            for page in &pages {
                if let Some((_, other)) = seen.iter().find(|(other, _)| other == page) {
                    return Err(input_error(format!(
                        "the images \"{other}\" and \"{}\" share the page at 0x{:x} ({} bytes), and the write of one erases the other",
                        segment.label, page.offset, page.size
                    )));
                }
                seen.push((*page, segment.label));
            }
            all.push(pages);
        }
        Ok(all)
    }
}

impl<S: SerialPort> Stm32SerialBackend<S> {
    fn changing(&mut self) -> Result<&mut Session, Error> {
        self.session()?.check_protection()?;
        let protocol = nanoflash_layout::manifest::Protocol::Stm32Serial;
        let session = self.session.as_mut();
        session.ok_or(Error::NotConnected { protocol })
    }

    /// Reads `buffer.len()` bytes of the flash, at most 256.
    async fn read_flash(&mut self, offset: u64, buffer: &mut [u8]) -> Result<(), Error> {
        let address = address(offset)?;
        let what = || format!("the read at address 0x{address:08x}");
        self.send(command::READ_MEMORY, what).await?;
        if self.read_block(address, buffer, what).await? {
            Ok(())
        } else {
            Err(refused(&what()))
        }
    }

    /// Erases the pages that this session has not erased yet, and checks that they are blank.
    async fn erase_pages(
        &mut self,
        pages: &[Page],
        mut report: impl FnMut(u64),
    ) -> Result<(), Error> {
        let mut rest = pages;
        let mut done = 0;
        while !rest.is_empty() {
            // The pages of one command.
            let mut size = 0_u64;
            let count = rest
                .iter()
                .take(command::PAGES)
                .take_while(|page| {
                    let fits = size == 0 || size.saturating_add(page.size) <= ERASE_CHUNK;
                    size = size.saturating_add(page.size);
                    fits
                })
                .count();
            let (batch, later) = rest.split_at_checked(count.max(1)).unwrap_or((rest, &[]));
            rest = later;
            let session = self.changing()?;
            let extended = session.extended;
            let dirty: Vec<Page> = batch
                .iter()
                .copied()
                .filter(|page| !session.blank.contains(&page.number))
                .collect();
            if let Some(first) = dirty.first() {
                session.changed = true;
                let start = address(first.offset)?;
                let what = || format!("the erase at address 0x{start:08x}");
                let erase = if extended {
                    command::EXTENDED_ERASE
                } else {
                    command::ERASE
                };
                let numbers: Vec<u16> = dirty.iter().map(|page| page.number).collect();
                let frame = command::erase_pages(extended, &numbers);
                let timeout = erase_timeout(dirty.iter().map(|page| page.size).sum());
                self.send(erase, what).await?;
                if !self.request(&frame, timeout, what).await? {
                    return Err(refused(&what()));
                }
                for page in &dirty {
                    self.check_blank(page).await?;
                }
                self.changing()?.blank.extend(numbers);
            }
            done += batch.iter().map(|page| page.size).sum::<u64>();
            report(done);
        }
        Ok(())
    }

    /// Checks the start of a page after its erase. AN3155 says that the bootloader gives no error
    /// for a page with a write protection, and the read of a whole page would take too long.
    async fn check_blank(&mut self, page: &Page) -> Result<(), Error> {
        let mut start = [0; command::BLOCK];
        self.read_flash(page.offset, &mut start).await?;
        if start.iter().all(|byte| *byte == 0xff) {
            return Ok(());
        }
        Err(device_error(format!(
            "the page at address 0x{:08x} is not blank after its erase: the page may have a write protection. nanoflash does not remove it: use STM32CubeProgrammer",
            address(page.offset)?
        )))
    }

    /// Erases `region`, which must cover whole pages.
    pub async fn erase(
        &mut self,
        region: Region,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        let session = self.changing()?;
        let pages = session.pages("the erase", region.offset, region.size, true)?;
        self.erase_pages(&pages, |done| {
            progress.report(ProgressEvent {
                stage: Stage::Erasing,
                offset: region.offset,
                done,
                total: region.size,
            });
        })
        .await
    }

    /// Erases the pages of each segment and writes it. Each segment must start on a page, and two
    /// segments of one call cannot share a page.
    pub async fn write(
        &mut self,
        segments: &[Segment<'_>],
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        let pages = self.changing()?.segments(segments)?;
        for (segment, pages) in segments.iter().zip(&pages) {
            let total = pages.iter().map(|page| page.size).sum();
            self.erase_pages(pages, |done| {
                progress.report(ProgressEvent {
                    stage: Stage::Erasing,
                    offset: segment.offset,
                    done,
                    total,
                });
            })
            .await?;
            self.changing()?
                .blank
                .retain(|blank| !pages.iter().any(|page| page.number == *blank));
            let mut done = 0;
            for chunk in segment.data.chunks(command::BLOCK) {
                let address = address(segment.offset.saturating_add(done))?;
                let what = || format!("the write at address 0x{address:08x}");
                self.send(command::WRITE_MEMORY, what).await?;
                let frame = command::address(address);
                if !self.request(&frame, super::ANSWER_TIMEOUT, what).await? {
                    return Err(refused(&what()));
                }
                let frame = command::write_data(chunk);
                if !self.request(&frame, WRITE_TIMEOUT, what).await? {
                    return Err(refused(&what()));
                }
                done = done.saturating_add(length(chunk));
                progress.report(ProgressEvent {
                    stage: Stage::Writing,
                    offset: segment.offset,
                    done,
                    total: length(segment.data),
                });
            }
        }
        Ok(())
    }

    /// Reads the flash back and compares it with `segments`.
    pub async fn verify(
        &mut self,
        segments: &[Segment<'_>],
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        self.session()?.check_protection()?;
        for segment in segments {
            let what = format!("the image \"{}\"", segment.label);
            let total = length(segment.data);
            self.session()?.end(&what, segment.offset, total)?;
            let mut done = 0;
            for chunk in segment.data.chunks(command::BLOCK) {
                let offset = segment.offset.saturating_add(done);
                let mut buffer = [0; command::BLOCK];
                let read = buffer.get_mut(..chunk.len()).unwrap_or_default();
                self.read_flash(offset, read).await?;
                let differs = (offset..)
                    .zip(chunk.iter().zip(read.iter()))
                    .find(|(_, (expected, actual))| expected != actual);
                if let Some((offset, (expected, actual))) = differs {
                    return Err(Error::Stm32Serial {
                        message: format!(
                            "{what} does not read back as written: the byte at address 0x{:08x} is 0x{actual:02x} instead of 0x{expected:02x}. Flash again; if it fails at the same place, the page may have a write protection",
                            address(offset)?
                        ),
                        class: ErrorClass::Verification,
                    });
                }
                done = done.saturating_add(length(chunk));
                progress.report(ProgressEvent {
                    stage: Stage::Verifying,
                    offset: segment.offset,
                    done,
                    total,
                });
            }
        }
        Ok(())
    }

    /// Reads `region` and hands it to `sink`.
    pub async fn read(
        &mut self,
        region: Region,
        sink: &mut dyn ReadSink,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        let session = self.session()?;
        session.check_protection()?;
        session.end("the read", region.offset, region.size)?;
        let mut buffer = [0; command::BLOCK];
        let mut done = 0;
        while done < region.size {
            let count = length(&buffer).min(region.size.saturating_sub(done));
            let count = usize::try_from(count).unwrap_or(command::BLOCK);
            let chunk = buffer.get_mut(..count).unwrap_or_default();
            let offset = region.offset.saturating_add(done);
            self.read_flash(offset, chunk).await?;
            deliver_chunk(sink, offset, chunk)?;
            done = done.saturating_add(length(chunk));
            progress.report(ProgressEvent {
                stage: Stage::Reading,
                offset: region.offset,
                done,
                total: region.size,
            });
        }
        Ok(())
    }

    /// Starts the application at the start of the flash with `Go`, without a reset: the pin BOOT0
    /// still chooses what the next reset starts. A flash without an application is an error, and
    /// the bootloader stays.
    pub async fn reset_to_application(&mut self) -> Result<(), Error> {
        self.session()?.check_protection()?;
        let mut stack = [0; 4];
        self.read_flash(0, &mut stack).await?;
        let start = address(0)?;
        if stack == [0xff; 4] {
            return Err(device_error(format!(
                "the flash has no application at address 0x{start:08x}, so the board stays in its bootloader"
            )));
        }
        let what = || {
            String::from(
                "the start of the application; a reset starts the application only when BOOT0 is 0",
            )
        };
        self.send(command::GO, what).await?;
        if !self
            .request(&command::address(start), super::ANSWER_TIMEOUT, what)
            .await?
        {
            return Err(refused(&what()));
        }
        self.session = None;
        Ok(())
    }

    /// Checks a whole flash before the first erase: the protection, the pages of every erase and
    /// of every image, and the end of the flash.
    pub fn check_plan(
        &self,
        erase_all: Option<Region>,
        erases: &[Region],
        segments: &[Segment<'_>],
    ) -> Result<(), Error> {
        let session = self.session()?;
        session.check_protection()?;
        for region in erase_all.iter().chain(erases) {
            session.pages("the erase", region.offset, region.size, true)?;
        }
        session.segments(segments).map(drop)
    }
}

impl<S: SerialPort> Backend for Stm32SerialBackend<S> {
    async fn connect(&mut self) -> Result<ChipInformation, Error> {
        Stm32SerialBackend::connect(self, &mut ()).await
    }

    async fn erase(&mut self, region: Region, progress: &mut dyn Progress) -> Result<(), Error> {
        Stm32SerialBackend::erase(self, region, progress).await
    }

    async fn write(
        &mut self,
        segments: &[Segment<'_>],
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        Stm32SerialBackend::write(self, segments, progress).await
    }

    async fn verify(
        &mut self,
        segments: &[Segment<'_>],
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        Stm32SerialBackend::verify(self, segments, progress).await
    }

    async fn read(
        &mut self,
        region: Region,
        sink: &mut dyn ReadSink,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        Stm32SerialBackend::read(self, region, sink, progress).await
    }

    async fn reset_to_application(&mut self) -> Result<(), Error> {
        Stm32SerialBackend::reset_to_application(self).await
    }

    fn check_plan(
        &self,
        erase_all: Option<Region>,
        erases: &[Region],
        segments: &[Segment<'_>],
    ) -> Result<(), Error> {
        Stm32SerialBackend::check_plan(self, erase_all, erases, segments)
    }
}

#[cfg(test)]
mod tests;
