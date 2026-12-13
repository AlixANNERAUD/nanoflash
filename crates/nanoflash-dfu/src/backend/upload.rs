//! Reading the memory of a device with `DFU_UPLOAD`: the read-back check of `verify` and the
//! `read` of a range.
//!
//! A DfuSe device reads from the address pointer, with block numbers from 2, after an abort that
//! brings it to `dfuIDLE`. A DFU 1.1 device sends its firmware from the start, with block numbers
//! from 0, and ends the upload with a block shorter than the transfer size.

use alloc::format;
use alloc::string::String;

use nanoflash_backend::backend::deliver_chunk;
use nanoflash_backend::backend::{Progress, ProgressEvent, ReadSink, Region, Segment, Stage};
use nanoflash_backend::error::Error;
use nanoflash_layout::manifest::Protocol;
use nanoflash_layout::transport::{TransportError, UsbDevice};

use super::dfuse::{FIRST_BLOCK, MINIMUM_BLOCK, read_pair, set_pointer};
use super::{DfuBackend, Session, input_error};
use crate::fetch::buffer;
use crate::request::{Status, abort, device_error, get_status, to_idle, upload};

/// Takes the bytes that arrive: their offset from the start of the range, and the bytes.
type Chunks<'a> = &'a mut dyn FnMut(u64, &[u8]) -> Result<(), Error>;

fn not_supported(range: Option<(u64, u64)>) -> Error {
    Error::ReadNotSupported {
        protocol: Protocol::Dfu,
        chip: None,
        secure_download_mode: false,
        partition: None,
        range,
    }
}

/// `DFU_UPLOAD`, with an explanation for a device that stalls. A read-protected device stalls and
/// reports `errVENDOR` in its status: the status tells that case from any other stall.
async fn upload_block<D: UsbDevice>(
    device: &mut D,
    interface: u8,
    block: u16,
    bytes: &mut [u8],
    address: u64,
) -> Result<usize, Error> {
    match upload(device, interface, block, bytes).await {
        Err(Error::Transport {
            error: TransportError::Stall,
            ..
        }) => {
            let protected = matches!(
                get_status(device, interface).await,
                Ok(report) if report.status == Status::Vendor
            );
            Err(device_error(if protected {
                format!(
                    "the device refused to send the block {block} (the memory at 0x{address:08x}): its read protection may be on, and only the tool of the maker of the chip removes it, for example STM32CubeProgrammer"
                )
            } else {
                format!(
                    "the device stalled the request for the block {block} (the memory at 0x{address:08x})"
                )
            }))
        }
        other => other,
    }
}

/// Reads `length` bytes of a DfuSe memory from `start`, an address, and hands them to `chunks`.
async fn upload_dfuse<D: UsbDevice>(
    device: &mut D,
    session: &Session,
    (start, length): (u64, u64),
    chunks: Chunks<'_>,
) -> Result<(), Error> {
    let interface = session.interface;
    let transfer = usize::from(session.functional.transfer_size).max(MINIMUM_BLOCK);
    let wanted = usize::try_from(length).unwrap_or(usize::MAX).min(transfer);
    let mut bytes = buffer(wanted.max(MINIMUM_BLOCK), "flash read buffer")?;
    let mut done = 0u64;
    let mut block = None;
    while done < length {
        let size = usize::try_from(length.saturating_sub(done))
            .unwrap_or(usize::MAX)
            .min(transfer);
        // A device sends 2 bytes at least: the last byte comes with a neighbour that is in a page
        // that the host can read.
        let (address, skip, request) = if size < MINIMUM_BLOCK {
            let at = start.saturating_add(done);
            let next_readable = session.memory.as_ref().is_none_or(|memory| {
                memory
                    .region
                    .page_at(at.saturating_add(1))
                    .is_some_and(|page| page.attributes.readable())
            });
            let (address, skip) = read_pair(at, next_readable);
            (address, skip, MINIMUM_BLOCK)
        } else {
            (start.saturating_add(done), 0, size)
        };
        // The address of a block is the pointer plus `(block - 2)` times the length of the
        // request: a block that is shorter than the others (the last one) needs its own pointer.
        let number = match block {
            Some(number) if !(size < transfer && done > 0) => number,
            _ => {
                // The first block, a short block, and the block after the 16-bit block number
                // ended. A device in `dfuUPLOAD-IDLE` does not take a command: it goes to
                // `dfuIDLE` first.
                if done > 0 {
                    abort(device, interface).await?;
                }
                set_pointer(device, interface, address).await?;
                abort(device, interface).await?;
                FIRST_BLOCK
            }
        };
        let target = bytes.get_mut(..request).unwrap_or_default();
        let received = upload_block(device, interface, number, target, address).await?;
        if received != request {
            return Err(device_error(format!(
                "the device sent {received} bytes of the block {number} at 0x{address:08x} instead of {request}"
            )));
        }
        chunks(
            done,
            target
                .get(skip..skip.saturating_add(size))
                .unwrap_or_default(),
        )?;
        done = done.saturating_add(u64::try_from(size).unwrap_or(u64::MAX));
        block = number.checked_add(1);
    }
    abort(device, interface).await
}

/// Reads `length` bytes of a DFU 1.1 firmware from the offset `skip` and hands them to `chunks`.
async fn upload_dfu_1_1<D: UsbDevice>(
    device: &mut D,
    session: &Session,
    (skip, length): (u64, u64),
    chunks: Chunks<'_>,
) -> Result<(), Error> {
    let interface = session.interface;
    let transfer = usize::from(session.functional.transfer_size).max(1);
    let mut bytes = buffer(transfer, "flash read buffer")?;
    let end = skip.saturating_add(length);
    let (mut position, mut index) = (0u64, 0u32);
    while position < end {
        let block = u16::try_from(index).map_err(|_| {
            device_error(format!(
                "the firmware has more than 65536 blocks of {transfer} bytes"
            ))
        })?;
        let received = upload_block(device, interface, block, &mut bytes, position).await?;
        let block_end = position.saturating_add(u64::try_from(received).unwrap_or(u64::MAX));
        // The part of the block that is in the range.
        let from = skip.max(position);
        let to = end.min(block_end);
        if from < to {
            let first = usize::try_from(from.saturating_sub(position)).unwrap_or(usize::MAX);
            let last = usize::try_from(to.saturating_sub(position)).unwrap_or(usize::MAX);
            let part = bytes.get(first..last).unwrap_or_default();
            chunks(from.saturating_sub(skip), part)?;
        }
        position = block_end;
        index = index.saturating_add(1);
        if received < transfer {
            break;
        }
    }
    if position < end {
        return Err(device_error(format!(
            "the device holds 0x{position:x} bytes of firmware, and 0x{end:x} bytes are needed"
        )));
    }
    abort(device, interface).await
}

impl<P: nanoflash_layout::transport::UsbProvider> DfuBackend<'_, P> {
    /// Whether `verify` can read the flash back. A device that cannot upload cannot. A DFU 1.1
    /// device that is not manifestation tolerant waits for a bus reset after the download and
    /// does not answer uploads.
    pub fn can_verify(&self) -> bool {
        self.session.as_ref().is_some_and(|session| {
            session.functional.can_upload()
                && (session.memory.is_some() || session.functional.manifestation_tolerant())
        })
    }

    /// Reads the flash that `segments` cover and checks it against them.
    pub async fn verify(
        &mut self,
        segments: &[Segment<'_>],
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        if !self.can_verify() {
            self.session()?;
            return Err(not_supported(None));
        }
        self.check_plan(None, &[], segments)?;
        let (device, session) = self.parts()?;
        let session = &*session;
        to_idle(device, session.interface).await?;
        for segment in segments.iter().filter(|segment| !segment.data.is_empty()) {
            let total = u64::try_from(segment.data.len()).unwrap_or(u64::MAX);
            let mut check = |at: u64, chunk: &[u8]| {
                compare(segment, at, chunk)?;
                progress.report(ProgressEvent {
                    stage: Stage::Verifying,
                    offset: segment.offset,
                    done: at.saturating_add(u64::try_from(chunk.len()).unwrap_or(u64::MAX)),
                    total,
                });
                Ok(())
            };
            match &session.memory {
                Some(memory) => {
                    let start = memory.region.address.saturating_add(segment.offset);
                    upload_dfuse(device, session, (start, total), &mut check).await?;
                }
                None => upload_dfu_1_1(device, session, (0, total), &mut check).await?,
            }
        }
        Ok(())
    }

    /// Reads `region` and hands the bytes to `sink` in order.
    pub async fn read(
        &mut self,
        region: Region,
        sink: &mut dyn ReadSink,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        let end = region.offset.saturating_add(region.size);
        let (device, session) = self.parts()?;
        let session = &*session;
        if !session.functional.can_upload() {
            return Err(not_supported(Some((region.offset, end))));
        }
        let flash_size = session.memory.as_ref().map(|memory| memory.region.size());
        if let Some(flash_size) = flash_size
            && end > flash_size
        {
            return Err(Error::ReadOutsideFlash {
                start: region.offset,
                end,
                flash_size,
            });
        }
        to_idle(device, session.interface).await?;
        let mut deliver = |at: u64, chunk: &[u8]| {
            let offset = region.offset.saturating_add(at);
            deliver_chunk(sink, offset, chunk)?;
            progress.report(ProgressEvent {
                stage: Stage::Reading,
                offset: region.offset,
                done: at.saturating_add(u64::try_from(chunk.len()).unwrap_or(u64::MAX)),
                total: region.size,
            });
            Ok(())
        };
        match &session.memory {
            Some(memory) => {
                let start = memory.region.address.saturating_add(region.offset);
                upload_dfuse(device, session, (start, region.size), &mut deliver).await
            }
            None => {
                upload_dfu_1_1(device, session, (region.offset, region.size), &mut deliver).await
            }
        }
    }
}

/// Checks the bytes that arrived at the offset `at` of the image `segment`.
fn compare(segment: &Segment<'_>, at: u64, chunk: &[u8]) -> Result<(), Error> {
    let start =
        usize::try_from(at).map_err(|_| input_error(String::from("the image is too long")))?;
    let expected = segment
        .data
        .get(start..start.saturating_add(chunk.len()))
        .ok_or_else(|| {
            device_error(format!(
                "the device sent 0x{:x} bytes at 0x{at:x} of the image \"{}\", which has 0x{:x} bytes",
                chunk.len(),
                segment.label,
                segment.data.len()
            ))
        })?;
    for (index, (want, got)) in expected.iter().zip(chunk).enumerate() {
        if want != got {
            return Err(Error::ReadBackDiffers {
                label: segment.label.into(),
                offset: segment
                    .offset
                    .saturating_add(at)
                    .saturating_add(u64::try_from(index).unwrap_or(u64::MAX)),
                expected: *want,
                actual: *got,
            });
        }
    }
    Ok(())
}
