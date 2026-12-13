//! Checking a whole flash before anything is erased.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use nanoflash_backend::backend::{Region, Segment};
use nanoflash_backend::error::Error;
use nanoflash_layout::manifest::Protocol;
use nanoflash_layout::transport::UsbProvider;

use super::dfuse::MINIMUM_BLOCK;
use super::{DfuBackend, Memory, input_error};
use crate::fetch::buffer_for;

/// The range of one segment, with its page span, for the overlap check.
struct Placed<'a> {
    label: &'a str,
    start: u64,
    /// The end of the last page that the segment touches. The backend erases it whole.
    page_end: u64,
}

impl<P: UsbProvider> DfuBackend<'_, P> {
    /// Checks, after `connect`, a whole flash as `flash` sends it. A DfuSe device needs every
    /// image to start on a page, every erase entry to cover whole pages, everything to lie in the
    /// pages that the host writes, and no two images to share a page. A DFU 1.1 device takes one
    /// image at offset 0 and no erase entry: it erases by itself.
    pub fn check_plan(
        &self,
        erase_all: Option<Region>,
        erases: &[Region],
        segments: &[Segment<'_>],
    ) -> Result<(), Error> {
        let session = self.session()?;
        let Some(memory) = &session.memory else {
            return check_dfu_1_1(erase_all, erases, segments);
        };
        for region in erase_all.iter().chain(erases) {
            let what = format!("erase region at 0x{:x}", region.offset);
            check_erase(memory, &what, *region)?;
        }
        let mut placed: Vec<Placed<'_>> = buffer_for(segments.len(), "image list")?;
        let transfer = u64::from(session.functional.transfer_size).max(MINIMUM_BLOCK as u64);
        for segment in segments.iter().filter(|segment| !segment.data.is_empty()) {
            placed.push(check_segment(memory, segment, transfer)?);
        }
        placed.sort_by_key(|entry| entry.start);
        for pair in placed.windows(2) {
            if let [first, second] = pair
                && first.page_end > second.start
            {
                return Err(Error::OverlappingImages {
                    first: first.label.into(),
                    second: second.label.into(),
                    first_end: first.page_end.saturating_sub(memory.region.address),
                    second_offset: second.start.saturating_sub(memory.region.address),
                });
            }
        }
        Ok(())
    }
}

fn check_dfu_1_1(
    erase_all: Option<Region>,
    erases: &[Region],
    segments: &[Segment<'_>],
) -> Result<(), Error> {
    if erase_all.is_some() || !erases.is_empty() {
        return Err(input_error(
            "a DFU 1.1 device erases by itself: it takes no erase entry".into(),
        ));
    }
    if segments.len() > 1 {
        return Err(input_error(format!(
            "a DFU 1.1 device takes one image, and the board has {}",
            segments.len()
        )));
    }
    match segments.first() {
        Some(segment) if segment.offset != 0 => Err(input_error(format!(
            "a DFU 1.1 device decides where the image goes: the image \"{}\" starts at 0x{:x} and must start at 0",
            segment.label, segment.offset
        ))),
        _ => Ok(()),
    }
}

/// The address of a flash offset, when the memory holds it.
fn address(memory: &Memory, offset: u64) -> Option<u64> {
    memory.region.address.checked_add(offset)
}

/// Checks that `[start, end)` lies in the pages that the host writes.
fn check_bounds(memory: &Memory, what: &str, start: u64, end: u64) -> Result<(), Error> {
    let base = memory.region.address;
    let flash_size = memory.region.size();
    let offset = start.saturating_sub(base);
    if end > memory.region.end() {
        return Err(Error::OutsideDetectedFlash {
            what: what.into(),
            end: end.saturating_sub(base),
            flash_size,
        });
    }
    if start < memory.writable_from {
        return Err(Error::BelowWritableFlash {
            what: what.into(),
            offset,
            writable_from: memory.writable_from.saturating_sub(base),
        });
    }
    if end > memory.writable_to {
        return Err(Error::AboveWritableFlash {
            what: what.into(),
            end: end.saturating_sub(base),
            writable_to: memory.writable_to.saturating_sub(base),
            protocol: Protocol::Dfu,
        });
    }
    Ok(())
}

pub(super) fn check_erase(memory: &Memory, what: &str, region: Region) -> Result<(), Error> {
    let end_offset = region.offset.saturating_add(region.size);
    let (Some(start), Some(end)) = (address(memory, region.offset), address(memory, end_offset))
    else {
        return Err(input_error(format!(
            "the {what} is outside the address space"
        )));
    };
    check_bounds(memory, &format!("the {what}"), start, end)?;
    let first = memory.region.page_at(start);
    let on_boundary = |at: u64| {
        memory
            .region
            .page_at(at)
            .is_some_and(|page| page.start == at)
    };
    let end_ok = end == memory.region.end() || on_boundary(end);
    if !first.is_some_and(|page| page.start == start) || !end_ok {
        let required = first.map_or(0, |page| page.end.saturating_sub(page.start));
        return Err(Error::MisalignedErase {
            entry: String::from(what),
            offset: region.offset,
            size: region.size,
            required,
        });
    }
    Ok(())
}

fn check_segment<'a>(
    memory: &Memory,
    segment: &Segment<'a>,
    transfer: u64,
) -> Result<Placed<'a>, Error> {
    let what = format!("image \"{}\"", segment.label);
    let length = u64::try_from(segment.data.len()).unwrap_or(u64::MAX);
    let end_offset = segment.offset.saturating_add(length);
    let (Some(start), Some(end)) = (address(memory, segment.offset), address(memory, end_offset))
    else {
        return Err(input_error(format!(
            "the {what} is outside the address space"
        )));
    };
    check_bounds(memory, &what, start, end)?;
    let first = memory.region.page_at(start);
    if !first.is_some_and(|page| page.start == start) {
        return Err(Error::MisalignedImage {
            label: segment.label.into(),
            offset: segment.offset,
            required: first.map_or(0, |page| page.end.saturating_sub(page.start)),
        });
    }
    let last = end
        .checked_sub(1)
        .and_then(|last| memory.region.page_at(last))
        .ok_or_else(|| input_error(format!("the {what} ends outside the memory")))?;
    // A device takes 2 bytes at least in a block: the engine sends the last byte with the byte
    // after it, which must be in the page that the backend erases.
    if length % transfer == 1 && last.end == end {
        return Err(input_error(format!(
            "the {what} ends with a block of one byte at the end of the page at 0x{:x}, and a device takes 2 bytes at least",
            last.start
        )));
    }
    Ok(Placed {
        label: segment.label,
        start,
        page_end: last.end,
    })
}
