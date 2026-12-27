//! The check of the pages that a write erases against the partitions of the layout.

use alloc::format;
use alloc::string::String;

use nanoflash_backend::error::Error;

use super::Prepared;
use crate::backend::Region;

/// Refuses a layout in which writing an image erases the start of another partition.
///
/// The device erases whole pages, and the backend erases the last page of an image whole. A
/// partition that starts after the end of an image, in the same page, would lose its first bytes.
/// The image of that partition cannot repair this: it must start on a page, so it cannot start
/// where the partition starts. `erased_page_at` gives the page that holds a flash offset, as the
/// backend erases it; it gives `None` for a device without pages and for a page that is not
/// erased. `error` makes the error of the protocol.
pub(super) fn check_pages(
    prepared: &Prepared,
    erased_page_at: impl Fn(u64) -> Option<Region>,
    error: fn(String) -> Error,
) -> Result<(), Error> {
    let Some(layout) = &prepared.layout else {
        return Ok(());
    };
    let base = layout.flash.base_address;
    for image in prepared
        .images
        .iter()
        .filter(|image| !image.bytes.is_empty())
    {
        let length = u64::try_from(image.bytes.len()).unwrap_or(u64::MAX);
        let Some(end) = image.offset.checked_add(length) else {
            continue;
        };
        let Some(page) = end.checked_sub(1).and_then(&erased_page_at) else {
            continue;
        };
        let page_end = page.offset.saturating_add(page.size);
        let victim = layout
            .partitions
            .iter()
            .filter(|partition| {
                partition.size != 0 && partition.offset >= end && partition.offset < page_end
            })
            .min_by_key(|partition| partition.offset);
        if let Some(partition) = victim {
            return Err(error(format!(
                "the image \"{}\" ends at offset 0x{end:x}, in the page at offsets 0x{:x}..0x{page_end:x} (addresses 0x{:08x}..0x{:08x}) of the device, and the device erases a page whole: writing the image would erase the start of the partition \"{}\", which starts at offset 0x{:x} in the same page. Start the partition \"{}\" at offset 0x{page_end:x} or later, on a page boundary",
                image.label,
                page.offset,
                base.saturating_add(page.offset),
                base.saturating_add(page_end),
                partition.definition.name,
                partition.offset,
                partition.definition.name,
            )));
        }
    }
    Ok(())
}
