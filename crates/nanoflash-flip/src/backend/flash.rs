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
    Budget, State, Status, download, get_status, to_idle, upload, wait_for_with_status,
};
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
            "a FLIP v1 bootloader has only a full application chip erase (0x{:x}..0x{:x}); the {what} covers 0x{:x}..0x{:x}",
            APPLICATION.offset,
            APPLICATION.offset.saturating_add(APPLICATION.size),
            region.offset,
            region.offset.saturating_add(region.size)
        )));
    }
    Ok(())
}
impl<D: UsbDevice> FlipBackend<D> {
    async fn send(&mut self, interface: u8, data: &[u8]) -> Result<(), Error> {
        let block = self.next_block();
        download(&mut self.device, interface, block, data)
            .await
            .map_err(map_error)
    }
    async fn erase_after_idle(
        &mut self,
        interface: u8,
        region: Region,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        self.erase_sent = true;
        self.send(interface, &command::chip_erase()).await?;
        wait_for_with_status(
            &mut self.device,
            interface,
            &[State::Idle],
            Status::NotDone,
            ERASE_BUDGET,
            &|| String::from("erasing the application flash"),
        )
        .await
        .map_err(map_error)?;
        self.erased = true;
        self.has_erased = true;
        progress.report(ProgressEvent {
            stage: Stage::Erasing,
            offset: region.offset,
            done: region.size,
            total: region.size,
        });
        Ok(())
    }
    async fn read_refused(&mut self, interface: u8, page_start: u64, error: Error) -> Error {
        if !matches!(
            error,
            Error::Transport {
                error: TransportError::Stall,
                ..
            }
        ) {
            return map_error(error);
        }
        match get_status(&mut self.device, interface).await {
            Ok(report) => {
                let protection = if self.has_erased {
                    ""
                } else {
                    "; a bootloader with read protection refuses each read until a full chip erase"
                };
                device_error(format!(
                    "the bootloader stalled the read of the page at 0x{page_start:x}: status {}, state {}{protection}",
                    report.status.description(),
                    report.state.name()
                ))
            }
            Err(error) => map_error(error),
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
            return Err(self.read_refused(interface, page_start, error).await);
        }
        let upload_block = self.next_block();
        let mut page = [0u8; PAGE_BYTES];
        match upload(&mut self.device, interface, upload_block, &mut page).await {
            Ok(PAGE_BYTES) => Ok(page),
            Ok(length) => Err(device_error(format!(
                "the device sent {length} bytes of the page at 0x{page_start:x} instead of {PAGE_BYTES}"
            ))),
            Err(error) => Err(self.read_refused(interface, page_start, error).await),
        }
    }
    /// Checks that erases cover the 12 KiB application, images start at 0 and stay below `0x3000`.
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
                    "a FLIP v1 ATmega16U2 has one application at offset 0: the image \"{}\" starts at 0x{:x} and must start at 0",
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
    /// Erases the full 12 KiB application region; any other region is refused.
    pub async fn erase(
        &mut self,
        region: Region,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        let interface = self.require_connected()?;
        check_application_region("erase entry", region)?;
        to_idle(&mut self.device, interface)
            .await
            .map_err(map_error)?;
        self.erase_after_idle(interface, region, progress).await
    }
    /// Erases first unless the connection already erased, writes 128-byte pages and ends idle.
    pub async fn write(
        &mut self,
        segments: &[Segment<'_>],
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        let interface = self.require_connected()?;
        self.check_plan(None, &[], segments)?;
        to_idle(&mut self.device, interface)
            .await
            .map_err(map_error)?;
        let has_data = segments.iter().any(|segment| !segment.data.is_empty());
        if has_data && !self.erased {
            self.erase_after_idle(interface, APPLICATION, progress)
                .await?;
        }
        if has_data {
            self.erased = false;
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
                    wait_for_with_status(
                        &mut self.device,
                        interface,
                        &[State::Idle, State::DownloadIdle],
                        Status::NotDone,
                        WRITE_BUDGET,
                        &|| format!("writing the page at 0x{page_start:x}"),
                    )
                    .await
                    .map_err(map_error)?;
                    done = done.saturating_add(u64::try_from(chunk.len()).unwrap_or(0));
                    progress.report(ProgressEvent {
                        stage: Stage::Writing,
                        offset: segment.offset,
                        done,
                        total,
                    });
                }
            }
            self.send(interface, &[]).await?;
            wait_for_with_status(
                &mut self.device,
                interface,
                &[State::Idle],
                Status::NotDone,
                WRITE_BUDGET,
                &|| String::from("ending the write download"),
            )
            .await
            .map_err(map_error)?;
        }
        Ok(())
    }
    /// Reads each page back; a difference is a verification error and a stall a device error.
    pub async fn verify(
        &mut self,
        segments: &[Segment<'_>],
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        let interface = self.require_connected()?;
        self.check_plan(None, &[], segments)?;
        to_idle(&mut self.device, interface)
            .await
            .map_err(map_error)?;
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
    /// Reads `region` of the flash, including the bootloader, to `sink`.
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
        to_idle(&mut self.device, interface)
            .await
            .map_err(map_error)?;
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
    /// Sends `04 03 01 00 00` and an empty download, accepting a device that leaves the bus.
    pub async fn reset_to_application(&mut self) -> Result<(), Error> {
        let interface = self.require_connected()?;
        to_idle(&mut self.device, interface)
            .await
            .map_err(map_error)?;
        self.send(interface, &command::start_application()).await?;
        let block = self.next_block();
        if let Err(error) = download(&mut self.device, interface, block, &[]).await {
            self.device.sleep(Duration::from_millis(500)).await;
            if get_status(&mut self.device, interface).await.is_ok() {
                return Err(map_error(error));
            }
        }
        self.interface = None;
        Ok(())
    }
}
