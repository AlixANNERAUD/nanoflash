//! Erasing and writing the pages of a DfuSe device, and leaving the DFU mode.

use alloc::format;
use alloc::vec::Vec;

use nanoflash_backend::backend::{Progress, ProgressEvent, Region, Segment, Stage};
use nanoflash_backend::error::Error;
use nanoflash_layout::transport::{UsbDevice, UsbProvider};

use super::dfuse::{FIRST_BLOCK, MINIMUM_BLOCK, erase_page, set_pointer, write_block};
use super::download::{download_image, leave};
use super::plan::check_erase;
use super::{DfuBackend, Memory, Session, input_error};
use crate::fetch::buffer_for;
use crate::request::{Status, device_error, download, get_status, to_idle};

/// Address ranges that this session erased and did not write since, in no order, without
/// overlap. The backend does not erase a page twice: `--erase-all` followed by a write would
/// erase every page of the image two times, and a page of 128 KiB takes seconds.
#[derive(Debug, Clone, Default)]
pub(crate) struct Blank {
    ranges: Vec<(u64, u64)>,
}

impl Blank {
    /// Whether `[start, end)` is in one range.
    fn covers(&self, start: u64, end: u64) -> bool {
        self.ranges
            .iter()
            .any(|&(from, to)| from <= start && end <= to)
    }

    fn add(&mut self, start: u64, end: u64) -> Result<(), Error> {
        let (mut first, mut last) = (start, end);
        self.ranges.retain(|&(from, to)| {
            let joins = to >= first && from <= last;
            if joins {
                first = first.min(from);
                last = last.max(to);
            }
            !joins
        });
        self.ranges.try_reserve(1).map_err(|_| out_of_memory())?;
        self.ranges.push((first, last));
        Ok(())
    }

    fn remove(&mut self, start: u64, end: u64) -> Result<(), Error> {
        let mut rest: Vec<(u64, u64)> =
            buffer_for(self.ranges.len().saturating_mul(2), "erased pages")?;
        for &(from, to) in &self.ranges {
            if to <= start || from >= end {
                rest.push((from, to));
                continue;
            }
            if from < start {
                rest.push((from, start));
            }
            if to > end {
                rest.push((end, to));
            }
        }
        self.ranges = rest;
        Ok(())
    }
}

fn out_of_memory() -> Error {
    Error::OutOfMemory {
        what: "erased pages".into(),
        size: 0,
    }
}

fn report(progress: &mut dyn Progress, stage: Stage, offset: u64, done: u64, total: u64) {
    progress.report(ProgressEvent {
        stage,
        offset,
        done,
        total,
    });
}

/// Erases the pages of `[start, end)`. `offset` is the flash offset that the progress events name:
/// it is the same in every event of one operation, like the offset of a write. A page that the
/// session erased and did not write is left as it is. `strict` makes a page that cannot be erased
/// an error: an explicit erase asks for it, and the write of an image does not need it, because
/// such a memory has no page to erase.
async fn erase_pages<D: UsbDevice>(
    device: &mut D,
    session: &mut Session,
    (start, end): (u64, u64),
    offset: u64,
    strict: bool,
    progress: &mut dyn Progress,
) -> Result<(), Error> {
    let Some(memory) = &session.memory else {
        return Err(input_error("a DFU 1.1 device erases by itself".into()));
    };
    let total = end.saturating_sub(start);
    let mut at = start;
    while at < end {
        let page = memory
            .region
            .page_at(at)
            .ok_or_else(|| input_error(format!("the address 0x{at:x} is outside the memory")))?;
        if !page.attributes.erasable() {
            if strict {
                return Err(device_error(format!(
                    "the page at 0x{:x} cannot be erased",
                    page.start
                )));
            }
        } else if !session.blank.covers(page.start, page.end) {
            erase_page(device, session.interface, page.start).await?;
            session.blank.add(page.start, page.end)?;
        }
        at = page.end;
        let done = at.min(end).saturating_sub(start);
        report(progress, Stage::Erasing, offset, done, total);
    }
    Ok(())
}

impl<P: UsbProvider> DfuBackend<'_, P> {
    /// The device and the session, which are two fields of the backend.
    pub(super) fn parts(&mut self) -> Result<(&mut P::Device, &mut Session), Error> {
        let device = self.device.as_mut().ok_or_else(super::disconnected)?;
        let session = self.session.as_mut().ok_or(Error::NotConnected {
            protocol: nanoflash_layout::manifest::Protocol::Dfu,
        })?;
        Ok((device, session))
    }

    /// Erases `region`, page by page. The command that erases the whole memory is never sent.
    pub async fn erase(
        &mut self,
        region: Region,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        let (device, session) = self.parts()?;
        let Some(memory) = &session.memory else {
            return Err(input_error("a DFU 1.1 device erases by itself".into()));
        };
        check_erase(memory, region)?;
        let start = memory.region.address.saturating_add(region.offset);
        let end = start.saturating_add(region.size);
        to_idle(device, session.interface).await?;
        erase_pages(device, session, (start, end), region.offset, true, progress).await
    }

    /// Writes `segments`: for each one, it erases the pages that the image covers (the pages that
    /// this session erased already stay as they are), sets the address pointer to the start of the
    /// image and sends the blocks.
    pub async fn write(
        &mut self,
        segments: &[Segment<'_>],
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        self.check_plan(None, &[], segments)?;
        let (device, session) = self.parts()?;
        // The memory is a copy: `erase_pages` borrows the session.
        let Some(memory) = session.memory.clone() else {
            // `check_plan` allows one image.
            return match segments.iter().find(|segment| !segment.data.is_empty()) {
                Some(segment) => {
                    let result = download_image(device, session, segment, progress).await;
                    if result.is_ok()
                        && let Some(session) = self.session.as_mut()
                    {
                        session.downloaded = true;
                    }
                    result
                }
                None => Ok(()),
            };
        };
        let transfer = usize::from(session.functional.transfer_size).max(MINIMUM_BLOCK);
        let interface = session.interface;
        to_idle(device, interface).await?;
        for segment in segments.iter().filter(|segment| !segment.data.is_empty()) {
            let (start, end) = segment_range(&memory, segment);
            erase_pages(
                device,
                session,
                (start, end),
                segment.offset,
                false,
                progress,
            )
            .await?;
            // The pages of the image are not blank any more. This holds from the first byte: an
            // image that fails half way leaves pages that the next write must erase again.
            let page_end = memory
                .region
                .page_at(end.saturating_sub(1))
                .map_or(end, |page| page.end);
            session.blank.remove(start, page_end)?;
            let total = u64::try_from(segment.data.len()).unwrap_or(u64::MAX);
            let mut done = 0u64;
            let mut block = Some(FIRST_BLOCK);
            set_pointer(device, interface, start).await?;
            for chunk in segment.data.chunks(transfer) {
                let address = start.saturating_add(done);
                // The address of a block is the pointer plus `(block - 2)` times the length of
                // the request: a block that is shorter than the others (the last one) needs its
                // own pointer and the number 2. The 16-bit block number ends in the same way.
                let short = chunk.len() < transfer && done > 0;
                let number = match block {
                    Some(number) if !short => number,
                    _ => {
                        set_pointer(device, interface, address).await?;
                        FIRST_BLOCK
                    }
                };
                match chunk {
                    // A device takes 2 bytes at least. The byte after the image is in the page
                    // that was erased (`check_plan`), so 0xFF there changes nothing.
                    [byte] => {
                        write_block(device, interface, number, address, &[*byte, 0xFF]).await?
                    }
                    _ => write_block(device, interface, number, address, chunk).await?,
                }
                block = number.checked_add(1);
                done = done.saturating_add(u64::try_from(chunk.len()).unwrap_or(u64::MAX));
                report(progress, Stage::Writing, segment.offset, done, total);
            }
        }
        Ok(())
    }

    /// Leaves the DFU mode: the device resets and starts the application at the start of the
    /// flash. The command is the address pointer, then a download of no bytes, then one status
    /// request, which the device may not answer because it left.
    pub async fn reset_to_application(&mut self) -> Result<(), Error> {
        let (device, session) = self.parts()?;
        let Some(memory) = &session.memory else {
            leave(device, session).await?;
            self.session = None;
            return Ok(());
        };
        let (address, interface) = (memory.region.address, session.interface);
        // A device in an open transfer (`dfuDNLOAD-IDLE`, `dfuUPLOAD-IDLE`) or in `dfuERROR` does
        // not take a command.
        to_idle(device, interface).await?;
        set_pointer(device, interface, address).await?;
        download(device, interface, 0, &[]).await?;
        // The device resets while it answers, or before: an error here means that it left.
        if let Ok(report) = get_status(device, interface).await
            && report.status != Status::Ok
        {
            return Err(device_error(format!(
                "the device reported {} when it left the DFU mode",
                report.status.description()
            )));
        }
        self.session = None;
        Ok(())
    }
}

/// The address range of a segment in the memory.
fn segment_range(memory: &Memory, segment: &Segment<'_>) -> (u64, u64) {
    let length = u64::try_from(segment.data.len()).unwrap_or(u64::MAX);
    let start = memory.region.address.saturating_add(segment.offset);
    (start, start.saturating_add(length))
}
