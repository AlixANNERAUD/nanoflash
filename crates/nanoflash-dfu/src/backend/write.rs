//! Erasing the pages of a DfuSe device.

use alloc::format;
use alloc::vec::Vec;

use nanoflash_backend::backend::{Progress, ProgressEvent, Region, Stage};
use nanoflash_backend::error::Error;
use nanoflash_layout::transport::{UsbDevice, UsbProvider};

use super::dfuse::erase_page;
use super::plan::check_erase;
use super::{DfuBackend, Session, input_error};
use crate::request::{device_error, to_idle};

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

/// Erases the pages of `[start, end)`. A page that the session erased and did not write is left
/// as it is. `strict` makes a page that cannot be erased an error: an explicit erase asks for it,
/// and the write of an image does not need it, because such a memory has no page to erase.
async fn erase_pages<D: UsbDevice>(
    device: &mut D,
    session: &mut Session,
    (start, end): (u64, u64),
    strict: bool,
    progress: &mut dyn Progress,
) -> Result<(), Error> {
    let Some(memory) = &session.memory else {
        return Err(input_error("a DFU 1.1 device erases by itself".into()));
    };
    let base = memory.region.address;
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
        report(
            progress,
            Stage::Erasing,
            page.start.saturating_sub(base),
            done,
            total,
        );
    }
    Ok(())
}

impl<P: UsbProvider> DfuBackend<'_, P> {
    /// The device and the session, which are two fields of the backend.
    fn parts(&mut self) -> Result<(&mut P::Device, &mut Session), Error> {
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
        let what = format!("erase region at 0x{:x}", region.offset);
        check_erase(memory, &what, region)?;
        let start = memory.region.address.saturating_add(region.offset);
        let end = start.saturating_add(region.size);
        to_idle(device, session.interface).await?;
        erase_pages(device, session, (start, end), true, progress).await
    }
}
