//! Erase, write, verify, read and start the application of an ATmega16U2 over FLIP v1.
use super::FlipBackend;
use crate::command;
use crate::{
    APPLICATION_SIZE, FLASH_SIZE, PAGE_BYTES, PAGE_SIZE, device_error, input_error, map_error,
};
use alloc::format;
use alloc::string::String;
use nanoflash_backend::backend::{
    Progress, ProgressEvent, ReadSink, Region, Segment, Stage, deliver_chunk,
};
use nanoflash_backend::error::Error;
use nanoflash_dfu::request::{
    Budget, MAXIMUM_POLL, MINIMUM_POLL, State, Status, download, get_status, upload,
};
use nanoflash_layout::manifest::Protocol;
use nanoflash_layout::transport::{Duration, TransportError, UsbDevice};
const APPLICATION: Region = Region {
    offset: 0,
    size: APPLICATION_SIZE,
};
const ERASE_BUDGET: Budget = Budget {
    time: Duration::from_secs(20),
};
const WRITE_BUDGET: Budget = Budget {
    time: Duration::from_secs(5),
};
fn check_application_region(what: &str, region: Region) -> Result<(), Error> {
    if region.offset != APPLICATION.offset || region.size != APPLICATION.size {
        return Err(input_error(format!(
            "an FLIP v1 bootloader has only a full application chip erase (0x{:x}..0x{:x}); the {what} covers 0x{:x}..0x{:x}",
            APPLICATION.offset,
            APPLICATION.offset.saturating_add(APPLICATION.size),
            region.offset,
            region.offset.saturating_add(region.size)
        )));
    }
    Ok(())
}
fn poll_sleep(poll_timeout: u32, left: Duration) -> Duration {
    Duration::from_millis(u64::from(poll_timeout))
        .max(MINIMUM_POLL)
        .min(MAXIMUM_POLL)
        .min(left)
}
fn read_refusal(error: Error, start: u64, end: u64) -> Error {
    match error {
        Error::Transport {
            error: TransportError::Stall,
            ..
        } => Error::ReadNotSupported {
            protocol: Protocol::Flip,
            chip: None,
            secure_download_mode: false,
            partition: None,
            range: Some((start, end)),
        },
        other => map_error(other),
    }
}
impl<D: UsbDevice> FlipBackend<D> {
    async fn send(&mut self, interface: u8, data: &[u8]) -> Result<(), Error> {
        let block = self.next_block();
        download(&mut self.device, interface, block, data)
            .await
            .map_err(map_error)
    }
    async fn wait_until(
        &mut self,
        interface: u8,
        expected: &[State],
        budget: Budget,
        what: &str,
    ) -> Result<(), Error> {
        let mut left = budget.time;
        loop {
            let report = get_status(&mut self.device, interface)
                .await
                .map_err(map_error)?;
            if report.status == Status::Ok && expected.contains(&report.state) {
                return Ok(());
            }
            if report.status != Status::Ok && report.status != Status::NotDone {
                return Err(device_error(format!(
                    "the device reported {} in state {} while {what}",
                    report.status.description(),
                    report.state.name()
                )));
            }
            let busy = matches!(
                report.state,
                State::DownloadSync | State::DownloadBusy | State::ManifestSync | State::Manifest
            );
            if !busy {
                return Err(device_error(format!(
                    "the device is in state {} with status {} while {what}",
                    report.state.name(),
                    report.status.description()
                )));
            }
            let sleep = poll_sleep(report.poll_timeout, left);
            if sleep.is_zero() {
                return Err(device_error(format!(
                    "the device stayed busy for {} ms while {what}",
                    budget.time.as_millis()
                )));
            }
            self.device.sleep(sleep).await;
            left = left.saturating_sub(sleep);
        }
    }
    async fn read_page(
        &mut self,
        interface: u8,
        page_start: u64,
    ) -> Result<[u8; PAGE_BYTES], Error> {
        let page_end = page_start.saturating_add(PAGE_SIZE);
        let start = u16::try_from(page_start).map_err(|_| {
            input_error(format!(
                "the flash offset 0x{page_start:x} has no 16-bit FLIP address"
            ))
        })?;
        let end = u16::try_from(page_end.saturating_sub(1)).map_err(|_| {
            input_error(format!(
                "the flash offset 0x{page_start:x} has no 16-bit FLIP address"
            ))
        })?;
        let display = command::display_flash(start, end);
        let display_block = self.next_block();
        if let Err(error) = download(&mut self.device, interface, display_block, &display).await {
            return Err(read_refusal(error, page_start, page_end));
        }
        let upload_block = self.next_block();
        let mut page = [0u8; PAGE_BYTES];
        match upload(&mut self.device, interface, upload_block, &mut page).await {
            Ok(PAGE_BYTES) => Ok(page),
            Ok(length) => Err(device_error(format!(
                "the device sent {length} bytes of the page at 0x{page_start:x} instead of {PAGE_BYTES}"
            ))),
            Err(error) => Err(read_refusal(error, page_start, page_end)),
        }
    }
    /// A partition of the layout that lies in the 12 KiB application region and is not written by
    /// an image is checked by nanoflash-flash before the first erase: this backend sees no layout.
    pub fn check_plan(
        &self,
        erase_all: Option<Region>,
        erases: &[Region],
        segments: &[Segment<'_>],
    ) -> Result<(), Error> {
        self.require_connected()?;
        for region in erase_all.iter().chain(erases) {
            check_application_region("erase entry", *region)?;
        }
        let mut first: Option<&str> = None;
        for segment in segments.iter().filter(|segment| !segment.data.is_empty()) {
            let length = u64::try_from(segment.data.len()).unwrap_or(u64::MAX);
            let end = segment.offset.checked_add(length).ok_or_else(|| {
                input_error(format!(
                    "the image \"{}\" at 0x{:x} with 0x{length:x} bytes overflows the address space",
                    segment.label, segment.offset
                ))
            })?;
            if segment.offset != 0 {
                return Err(input_error(format!(
                    "an FLIP v1 ATmega16U2 has one application at offset 0: the image \"{}\" starts at 0x{:x} and must start at 0",
                    segment.label, segment.offset
                )));
            }
            if end > APPLICATION_SIZE {
                return Err(input_error(format!(
                    "the image \"{}\" covers 0x0..0x{end:x}, past the application region 0x0..0x{APPLICATION_SIZE:x}: the bootloader occupies 0x{APPLICATION_SIZE:x}..0x{FLASH_SIZE:x} and is never erased or written",
                    segment.label
                )));
            }
            if let Some(other) = first {
                return Err(input_error(format!(
                    "the images \"{other}\" and \"{}\" both start at 0x0 in the application region 0x0..0x{APPLICATION_SIZE:x}: give one image",
                    segment.label
                )));
            }
            first = Some(segment.label);
        }
        Ok(())
    }
    pub async fn erase(
        &mut self,
        region: Region,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        let interface = self.require_connected()?;
        check_application_region("erase entry", region)?;
        self.send(interface, &command::chip_erase()).await?;
        self.wait_until(
            interface,
            &[State::Idle],
            ERASE_BUDGET,
            "erasing the application flash",
        )
        .await?;
        progress.report(ProgressEvent {
            stage: Stage::Erasing,
            offset: region.offset,
            done: region.size,
            total: region.size,
        });
        Ok(())
    }
    pub async fn write(
        &mut self,
        segments: &[Segment<'_>],
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        let interface = self.require_connected()?;
        self.check_plan(None, &[], segments)?;
        for segment in segments.iter().filter(|segment| !segment.data.is_empty()) {
            let total = u64::try_from(segment.data.len()).unwrap_or(u64::MAX);
            let mut done = 0u64;
            for (page_index, chunk) in segment.data.chunks(PAGE_BYTES).enumerate() {
                let page_start = u64::try_from(page_index)
                    .unwrap_or(u64::MAX)
                    .saturating_mul(PAGE_SIZE);
                let mut page = [0xFFu8; PAGE_BYTES];
                let target = page.get_mut(..chunk.len()).ok_or_else(|| {
                    input_error(format!(
                        "the page at 0x{page_start:x} is larger than 0x{PAGE_BYTES:x} bytes"
                    ))
                })?;
                target.copy_from_slice(chunk);
                let page_address = u16::try_from(page_start).map_err(|_| {
                    input_error(format!(
                        "the flash offset 0x{page_start:x} has no 16-bit FLIP address"
                    ))
                })?;
                let frame = command::write_frame(page_address, &page)?;
                let block = self.next_block();
                download(&mut self.device, interface, block, &frame)
                    .await
                    .map_err(map_error)?;
                self.wait_until(
                    interface,
                    &[State::Idle, State::DownloadIdle],
                    WRITE_BUDGET,
                    &format!("writing the page at 0x{page_start:x}"),
                )
                .await?;
                done = done.saturating_add(u64::try_from(chunk.len()).unwrap_or(0));
                progress.report(ProgressEvent {
                    stage: Stage::Writing,
                    offset: segment.offset,
                    done,
                    total,
                });
            }
        }
        Ok(())
    }
    pub async fn verify(
        &mut self,
        segments: &[Segment<'_>],
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        let interface = self.require_connected()?;
        self.check_plan(None, &[], segments)?;
        for segment in segments.iter().filter(|segment| !segment.data.is_empty()) {
            let total = u64::try_from(segment.data.len()).unwrap_or(u64::MAX);
            let mut done = 0u64;
            for (page_index, chunk) in segment.data.chunks(PAGE_BYTES).enumerate() {
                let page_start = u64::try_from(page_index)
                    .unwrap_or(u64::MAX)
                    .saturating_mul(PAGE_SIZE);
                let mut expected = [0xFFu8; PAGE_BYTES];
                let target = expected.get_mut(..chunk.len()).ok_or_else(|| {
                    input_error(format!(
                        "the page at 0x{page_start:x} is larger than 0x{PAGE_BYTES:x} bytes"
                    ))
                })?;
                target.copy_from_slice(chunk);
                let actual = self.read_page(interface, page_start).await?;
                for (index, (want, got)) in expected.iter().zip(actual.iter()).enumerate() {
                    if want != got {
                        return Err(Error::ReadBackDiffers {
                            label: String::from(segment.label),
                            offset: page_start.saturating_add(u64::try_from(index).unwrap_or(0)),
                            expected: *want,
                            actual: *got,
                        });
                    }
                }
                done = done.saturating_add(u64::try_from(chunk.len()).unwrap_or(0));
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
    pub async fn read(
        &mut self,
        region: Region,
        sink: &mut dyn ReadSink,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        let interface = self.require_connected()?;
        let end = region
            .offset
            .checked_add(region.size)
            .ok_or(Error::ReadOutsideFlash {
                start: region.offset,
                end: u64::MAX,
                flash_size: FLASH_SIZE,
            })?;
        if end > FLASH_SIZE {
            return Err(Error::ReadOutsideFlash {
                start: region.offset,
                end,
                flash_size: FLASH_SIZE,
            });
        }
        if region.size == 0 {
            return Ok(());
        }
        let first_page = region.offset / PAGE_SIZE;
        let last_page = (end - 1) / PAGE_SIZE;
        let mut done = 0u64;
        for page_index in first_page..=last_page {
            let page_start = page_index.checked_mul(PAGE_SIZE).ok_or_else(|| {
                input_error(format!("the page at index 0x{page_index:x} is too large"))
            })?;
            let page = self.read_page(interface, page_start).await?;
            let page_end = page_start.saturating_add(PAGE_SIZE);
            let overlap_start = region.offset.max(page_start);
            let overlap_end = end.min(page_end);
            let from = usize::try_from(overlap_start.saturating_sub(page_start)).unwrap_or(0);
            let to = usize::try_from(overlap_end.saturating_sub(page_start)).unwrap_or(0);
            let chunk = page.get(from..to).ok_or_else(|| {
                device_error(format!(
                    "the page at 0x{page_start:x} is shorter than the requested range"
                ))
            })?;
            deliver_chunk(sink, overlap_start, chunk)?;
            done = done.saturating_add(u64::try_from(chunk.len()).unwrap_or(0));
            progress.report(ProgressEvent {
                stage: Stage::Reading,
                offset: region.offset,
                done,
                total: region.size,
            });
        }
        Ok(())
    }
    pub async fn reset_to_application(&mut self) -> Result<(), Error> {
        let interface = self.require_connected()?;
        let start = command::start_application();
        self.send(interface, &start).await?;
        let block = self.next_block();
        match download(&mut self.device, interface, block, &[]).await {
            Ok(()) => {}
            Err(Error::Transport {
                error: TransportError::Disconnected,
                ..
            }) => {}
            Err(error) => return Err(map_error(error)),
        }
        self.interface = None;
        Ok(())
    }
}
