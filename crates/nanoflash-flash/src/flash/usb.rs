//! Flashing, reading and detecting a board over USB: the DFU, PICOBOOT and FLIP backends.
//!
//! A USB device is not a serial port, so these functions take a device and a provider of the USB
//! traits of `nanoflash::transport`. They run the same sequence as `flash` and `read`: the images
//! are read and checked before the device is touched, and the board is reset into its application
//! at the end.
//!
//! DFU cannot read the chip of a board, FLIP names the chip from its USB identity and PICOBOOT
//! tells the chip but not the board, so the manifest must name one board: by the USB identity of
//! the device, or with `board_identifier`.

use alloc::format;
use alloc::string::String;
#[cfg(feature = "dfu")]
use alloc::vec::Vec;

use nanoflash_backend::error::{Error, ErrorClass};
#[cfg(feature = "dfu")]
use nanoflash_dfu::{DfuBackend, DfuOptions};
#[cfg(feature = "flip")]
use nanoflash_flip::{APPLICATION_SIZE as FLIP_APPLICATION_SIZE, FlipBackend};
use nanoflash_layout::manifest::{Manifest, Protocol};
#[cfg(feature = "dfu")]
use nanoflash_layout::transport::DeviceFilter;
use nanoflash_layout::transport::{UsbDevice, UsbProvider};
#[cfg(feature = "picoboot")]
use nanoflash_picoboot::{FLASH_BASE, PicobootBackend, SECTOR};

#[cfg(feature = "dfu")]
use super::prepare::Warning;
use super::prepare::{Prepared, read_layout};
use super::read::{missing_partition, run_read};
use super::{
    FlashOptions, FlashReport, Hooks, ImageSource, ReadHooks, ReadOptions, ReadRange, ReadReport,
    Selection, Session, prepare, run_flash, select,
};
#[cfg(feature = "dfu")]
use super::{bootloader_devices, reset};
#[cfg(any(feature = "dfu", feature = "picoboot"))]
use crate::backend::Region;
#[cfg(feature = "picoboot")]
use crate::backend::Segment;
use crate::backend::{BackendOptions, ChipInformation, Progress, Stage};

#[cfg(feature = "dfu")]
impl<U: UsbProvider> Session for DfuBackend<'_, U> {
    async fn connect_reporting(
        &mut self,
        progress: &mut dyn Progress,
    ) -> Result<ChipInformation, Error> {
        DfuBackend::connect(self, progress).await
    }

    fn unverifiable(&self) -> Option<Warning> {
        (!self.can_verify()).then_some(Warning::NotVerifiedDfu)
    }

    fn check_layout(&self, prepared: &Prepared) -> Result<(), Error> {
        check_pages(prepared, |offset| self.erased_page_at(offset), dfu_error)
    }

    fn failed_reset_is_warning(&self) -> bool {
        true
    }
}

#[cfg(feature = "picoboot")]
impl<D: UsbDevice> Session for PicobootBackend<D> {
    async fn connect_reporting(
        &mut self,
        progress: &mut dyn Progress,
    ) -> Result<ChipInformation, Error> {
        PicobootBackend::connect(self, progress).await
    }

    /// The backend erases the 4 KiB sectors that an image covers, the last one whole.
    fn check_layout(&self, prepared: &Prepared) -> Result<(), Error> {
        let sector = |offset: u64| {
            Some(Region {
                offset: offset - offset % SECTOR,
                size: SECTOR,
            })
        };
        check_pages(prepared, sector, picoboot_error)
    }

    /// The boot ROM does not tell the size of the chip: a plan that ends after it would erase the
    /// start of the flash.
    async fn check_device(
        &mut self,
        erase_all: Option<Region>,
        erases: &[Region],
        segments: &[Segment<'_>],
        layout_size: Option<u64>,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        let erases = erase_all.iter().chain(erases);
        let erases = erases.map(|region| region.offset.saturating_add(region.size));
        let segments = segments.iter().map(|segment| {
            let size = u64::try_from(segment.data.len()).unwrap_or(u64::MAX);
            segment.offset.saturating_add(size)
        });
        let end = erases.chain(segments).max().unwrap_or(0);
        self.check_repeat(end, layout_size, progress).await
    }

    fn failed_reset_is_warning(&self) -> bool {
        true
    }
}

#[cfg(feature = "flip")]
impl<D: UsbDevice> Session for FlipBackend<D> {
    async fn connect_reporting(
        &mut self,
        progress: &mut dyn Progress,
    ) -> Result<ChipInformation, Error> {
        let _ = progress;
        FlipBackend::connect(self).await
    }

    fn check_layout(&self, prepared: &Prepared) -> Result<(), Error> {
        check_flip_layout(prepared)
    }

    fn failed_reset_is_warning(&self) -> bool {
        true
    }

    fn starts_after_failure(&self) -> bool {
        FlipBackend::starts_after_failure(self)
    }
}

#[cfg(feature = "dfu")]
fn dfu_error(message: String) -> Error {
    Error::Dfu {
        message,
        class: ErrorClass::Input,
    }
}

#[cfg(feature = "flip")]
fn flip_error(message: String) -> Error {
    Error::Flip {
        message,
        class: ErrorClass::Input,
    }
}

#[cfg(feature = "picoboot")]
fn picoboot_error(message: String) -> Error {
    Error::Picoboot {
        message,
        class: ErrorClass::Input,
    }
}

/// Refuses a layout whose flash is not at the address of the flash of the RP2350, 0x10000000: the
/// addresses of an Intel HEX, ELF or UF2 image, and those of the messages, would be wrong.
#[cfg(feature = "picoboot")]
fn check_base_address(
    board: &nanoflash_layout::manifest::Board,
    base_address: Option<u64>,
) -> Result<(), Error> {
    match base_address {
        Some(base) if base != FLASH_BASE => Err(picoboot_error(format!(
            "the layout of the board \"{}\" has the base address 0x{base:x}, but the flash of the RP2350 is at 0x{FLASH_BASE:x}: set base-address = 0x{FLASH_BASE:x} in the section [flash] of the layout",
            board.identifier
        ))),
        _ => Ok(()),
    }
}

/// Refuses a layout in which an FLIP chip erase would erase a partition that no image writes.
///
/// The ATmega16U2 erases the whole 12 KiB application region before writing, so a partition that
/// lies in it and is not the target of an image would lose its bytes. The bootloader region at
/// `0x3000..0x4000` is outside the erased region and is not checked.
#[cfg(feature = "flip")]
fn check_flip_layout(prepared: &Prepared) -> Result<(), Error> {
    let Some(layout) = &prepared.layout else {
        return Ok(());
    };
    for partition in &layout.partitions {
        if partition.size == 0 || partition.offset >= FLIP_APPLICATION_SIZE {
            continue;
        }
        let written = prepared
            .images
            .iter()
            .filter(|image| !image.bytes.is_empty())
            .any(|image| image.partition.as_deref() == Some(partition.definition.name.as_str()));
        if !written {
            return Err(flip_error(format!(
                "the partition \"{}\" at offsets 0x{:x}..0x{:x} lies in the application region 0x0..0x{:x} of the ATmega16U2, which a FLIP chip erase erases whole: a FLIP flash needs an image for every partition in that region, and no image writes this partition; add an image for the partition or move it outside the application region",
                partition.definition.name,
                partition.offset,
                partition.end(),
                FLIP_APPLICATION_SIZE,
            )));
        }
    }
    Ok(())
}

/// Refuses a layout in which writing an image erases the start of another partition.
///
/// A DfuSe device erases whole pages, and the backend erases the last page of an image whole. A
/// partition that starts after the end of an image, in the same page, would lose its first bytes.
/// The image of that partition cannot repair this: it must start on a page, so it cannot start
/// where the partition starts. `erased_page_at` gives the page that holds a flash offset, as the
/// backend erases it; it gives `None` for a device without pages and for a page that is not
/// erased. `error` makes the error of the protocol.
#[cfg(any(feature = "dfu", feature = "picoboot"))]
fn check_pages(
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

/// The only board that the selection holds. DFU and FLIP cannot read the board from the chip,
/// and boards with the same chip cannot be told apart, so several candidates are refused.
fn single_board<'m>(
    selection: &Selection<'m>,
) -> Result<&'m nanoflash_layout::manifest::Board, Error> {
    if !matches!(
        selection.protocol,
        Protocol::Dfu | Protocol::Picoboot | Protocol::Flip
    ) {
        let board = selection
            .boards
            .first()
            .map(|board| board.identifier.clone());
        return Err(Error::NotUsbProtocol {
            board: board.unwrap_or_default(),
            protocol: selection.protocol,
        });
    }
    match selection.boards.as_slice() {
        [board] => Ok(board),
        boards => Err(Error::BoardRequired {
            boards: boards
                .iter()
                .map(|board| board.identifier.clone())
                .collect(),
        }),
    }
}

/// The options of the DFU backend for `board`, whose layout has the flash at `base_address`.
#[cfg(feature = "dfu")]
fn dfu_options(
    board: &nanoflash_layout::manifest::Board,
    backend: &BackendOptions,
    base_address: Option<u64>,
) -> DfuOptions {
    let devices: Vec<DeviceFilter> = if backend.bootloader_devices.is_empty() {
        bootloader_devices(&[board])
    } else {
        backend.bootloader_devices.clone()
    };
    DfuOptions {
        alternate: None,
        expected_chip: Some(board.chip.clone()),
        bootloader_devices: devices,
        base_address,
    }
}

/// Flashes the board `manifest` has for the USB device `device`, which `provider` can open again
/// after a detach.
///
/// The board is the one `options.board_identifier` names, else the one that lists the USB
/// identity of the device. It has the protocol `dfu`, `picoboot` or `flip`. Its images are read
/// and checked before the device is touched. After the connection, the layout is checked against
/// the pages that the device erases (the pages that a DFU device reports, the 4 KiB sectors of an
/// RP2350, the whole 12 KiB application region of an ATmega16U2): writing an image must not erase
/// the start of another partition (a page is erased whole). Once connected, the board is reset
/// into its application whether flashing succeeds or not; a board that stays in its bootloader
/// after a good flash is a warning.
///
/// A board with the protocol `picoboot` needs a layout whose flash is at 0x10000000, when it has
/// a layout. `provider` is not used for it: the RP2350 does not leave BOOTSEL mode before the
/// reset. `provider` is not used for `flip` either: an ATmega16U2 in FLIP DFU mode stays in that
/// mode until a start-application command.
///
/// `options.erase_all` erases the pages that the device lets the host write, page by page. It
/// never sends the command that erases the whole memory. For `flip`, `options.erase_all` is
/// limited to the 12 KiB application region and never reaches the bootloader.
pub async fn flash_usb<U: UsbProvider, S: ImageSource>(
    manifest: &Manifest,
    device: U::Device,
    provider: &mut U,
    hooks: Hooks<'_, S>,
    options: &FlashOptions,
) -> Result<FlashReport, Error> {
    let Hooks {
        source,
        verifier,
        progress,
    } = hooks;
    let identity = device.identity();
    let selection = select(
        manifest,
        Some(&identity),
        options.board_identifier.as_deref(),
    )?;
    let board = single_board(&selection)?;
    let prepared = prepare(board, source, verifier).await?;
    let base_address = prepared
        .layout
        .as_ref()
        .map(|layout| layout.flash.base_address);
    let hooks = Hooks {
        source,
        verifier,
        progress,
    };
    match selection.protocol {
        #[cfg(feature = "dfu")]
        Protocol::Dfu => {
            let dfu = dfu_options(board, &options.backend, base_address);
            let mut backend = DfuBackend::new(device, provider, selection.reset.clone(), dfu)?;
            run_flash(&mut backend, &selection, Some(prepared), hooks, options).await
        }
        #[cfg(feature = "picoboot")]
        Protocol::Picoboot => {
            let _ = provider;
            check_base_address(board, base_address)?;
            let mut backend = PicobootBackend::new(device, selection.reset.clone())?;
            run_flash(&mut backend, &selection, Some(prepared), hooks, options).await
        }
        #[cfg(feature = "flip")]
        Protocol::Flip => {
            let _ = (provider, base_address);
            let mut backend = FlipBackend::new(device, selection.reset.clone())?;
            run_flash(&mut backend, &selection, Some(prepared), hooks, options).await
        }
        protocol => Err(Error::ProtocolNotEnabled { protocol }),
    }
}

/// Reads the flash of the board `manifest` has for the USB device `device`, and hands the bytes
/// to `hooks.sink`.
///
/// The board is chosen as [`flash_usb`] chooses it. The range is checked against the flash that
/// the device reports. A read protected device refuses with an error that says so: nanoflash never
/// removes the protection, which erases the flash. Once connected, the board is reset into its
/// application whether the read succeeds or not. Nothing is erased or written.
pub async fn read_usb<U: UsbProvider, S: ImageSource>(
    manifest: &Manifest,
    device: U::Device,
    provider: &mut U,
    hooks: ReadHooks<'_, S>,
    options: &ReadOptions,
) -> Result<ReadReport, Error> {
    let ReadHooks {
        source,
        progress,
        sink,
    } = hooks;
    let identity = device.identity();
    let selection = select(
        manifest,
        Some(&identity),
        options.board_identifier.as_deref(),
    )?;
    let board = single_board(&selection)?;
    // The layout gives the base address of the flash that `DfuOptions` needs to pick the memory
    // of the device (and that PICOBOOT checks), whatever the range is, and the offsets of a
    // partition to read.
    let early = read_layout(board, source).await?;
    let resolved = early.as_ref().map(|(_, resolved)| resolved);
    if let ReadRange::Partition(name) = &options.range
        && resolved.is_none_or(|resolved| resolved.partition(name).is_none())
    {
        return Err(missing_partition(board, resolved, name));
    }
    let base_address = resolved.map(|resolved| resolved.flash.base_address);
    let hooks = ReadHooks {
        source,
        progress,
        sink,
    };
    match selection.protocol {
        #[cfg(feature = "dfu")]
        Protocol::Dfu => {
            let dfu = dfu_options(board, &options.backend, base_address);
            let mut backend = DfuBackend::new(device, provider, selection.reset.clone(), dfu)?;
            run_read(&mut backend, &selection, early, hooks, options).await
        }
        #[cfg(feature = "picoboot")]
        Protocol::Picoboot => {
            let _ = provider;
            check_base_address(board, base_address)?;
            let mut backend = PicobootBackend::new(device, selection.reset.clone())?;
            run_read(&mut backend, &selection, early, hooks, options).await
        }
        #[cfg(feature = "flip")]
        Protocol::Flip => {
            let _ = (provider, base_address);
            let mut backend = FlipBackend::new(device, selection.reset.clone())?;
            run_read(&mut backend, &selection, early, hooks, options).await
        }
        protocol => Err(Error::ProtocolNotEnabled { protocol }),
    }
}

/// Connects to the USB device `device` and tells what it is. Nothing is transferred.
///
/// The device 2e8a:000f is the boot ROM of an RP2350 in BOOTSEL mode, and speaks PICOBOOT: it
/// stays in BOOTSEL mode, and `provider` is not used. The device 2e8a:0003 (an RP2040) is refused
/// with an error that says to write it through its drive. The device 03eb:2fef is an ATmega16U2
/// in FLIP DFU mode, and speaks FLIP: it stays in the DFU mode, `provider` is not used, and no
/// start-application command is sent. Any other device speaks DFU. For an RP2350 whose OTP gives
/// the boot ROM another USB identity, call `detect_picoboot`.
///
/// A DFU device that runs its application is detached into the DFU mode to be identified, and the
/// function resets it into its application afterwards: a failed reset is a message and the chip is
/// returned. A device that was in the DFU mode already, as a board that the user started with its
/// BOOT0 button, stays in the DFU mode.
///
/// DFU cannot read the chip of a device: the chip is `stm32` for a DfuSe device (the system
/// bootloader of an STM32 chip) and `dfu` for a DFU 1.1 device. FLIP reports the chip
/// `atmega16u2`. The flash size comes from the memory layout string of a DfuSe device, or from
/// the chip table for FLIP. `options.bootloader_devices` lists the USB identities that the device
/// shows in the DFU mode, for an application that has to be detached.
pub async fn detect_usb<U: UsbProvider>(
    device: U::Device,
    provider: &mut U,
    options: &BackendOptions,
    progress: &mut dyn Progress,
) -> Result<ChipInformation, Error> {
    // The boot ROM of the RP2040 (0003) has a PICOBOOT interface too: the backend tells that
    // nanoflash writes it through its drive.
    let identity = device.identity();
    let protocol = match (identity.vendor, identity.product) {
        (0x2e8a, 0x0003 | 0x000f) => Protocol::Picoboot,
        (0x03eb, 0x2fef) => Protocol::Flip,
        _ => Protocol::Dfu,
    };
    match protocol {
        #[cfg(feature = "dfu")]
        Protocol::Dfu => detect_dfu(device, provider, options, progress).await,
        #[cfg(feature = "picoboot")]
        Protocol::Picoboot => {
            let _ = (provider, options);
            detect_picoboot(device, progress).await
        }
        #[cfg(feature = "flip")]
        Protocol::Flip => {
            let _ = (provider, options);
            detect_flip(device, progress).await
        }
        protocol => Err(Error::ProtocolNotEnabled { protocol }),
    }
}

/// [`detect_usb`] for an ATmega16U2 in FLIP DFU mode. The device stays in the DFU mode.
#[cfg(feature = "flip")]
pub async fn detect_flip<D: UsbDevice>(
    device: D,
    progress: &mut dyn Progress,
) -> Result<ChipInformation, Error> {
    let mut backend = FlipBackend::new(device, None)?;
    super::report(progress, Stage::Connecting, 0, 0, 0);
    FlipBackend::connect(&mut backend)
        .await
        .map_err(|error| error.during(|| "connecting".into()))
}

/// Connects to the boot ROM of an RP2350 in BOOTSEL mode through its PICOBOOT interface, whatever
/// its USB identity is, and tells what it is. Nothing is written, and the device stays in BOOTSEL
/// mode. The function releases the exclusive access to the flash at the end, so that the BOOTSEL
/// drive takes files; when that fails, it says so in a message and returns the chip.
#[cfg(feature = "picoboot")]
pub async fn detect_picoboot<D: UsbDevice>(
    device: D,
    progress: &mut dyn Progress,
) -> Result<ChipInformation, Error> {
    let mut backend = PicobootBackend::new(device, None)?;
    super::report(progress, Stage::Connecting, 0, 0, 0);
    let chip = backend
        .connect(progress)
        .await
        .map_err(|error| error.during(|| "connecting".into()))?;
    if let Err(error) = backend.release().await {
        progress.message(&format!(
            "could not release the BOOTSEL drive: {error}; unplug the board before you copy a file to the drive"
        ));
    }
    Ok(chip)
}

/// [`detect_usb`] for a DFU device.
#[cfg(feature = "dfu")]
async fn detect_dfu<U: UsbProvider>(
    device: U::Device,
    provider: &mut U,
    options: &BackendOptions,
    progress: &mut dyn Progress,
) -> Result<ChipInformation, Error> {
    let dfu = DfuOptions {
        bootloader_devices: options.bootloader_devices.clone(),
        ..DfuOptions::default()
    };
    let mut backend = DfuBackend::new(device, provider, None, dfu)?;
    super::report(progress, Stage::Connecting, 0, 0, 0);
    let chip = backend
        .connect(progress)
        .await
        .map_err(|error| error.during(|| "connecting".into()))?;
    if backend.detached_application()
        && let Err(error) = reset(&mut backend, progress).await
    {
        progress.message(&format!(
            "could not reset into the application: {error}; press the reset button of the board"
        ));
    }
    Ok(chip)
}

#[cfg(all(test, feature = "dfu"))]
mod tests {
    use super::*;
    use crate::flash::prepare::{ImagePlacement, PreparedImage, SourceFormat};
    use alloc::string::ToString;
    use nanoflash_layout::layout::Layout;

    /// The flash of an STM32F411: 16 KiB sectors up to 0x10000, one of 64 KiB, then 128 KiB.
    fn page(offset: u64) -> Option<Region> {
        let (start, size) = match offset {
            0..0x1_0000 => (offset & !0x3fff, 0x4000),
            0x1_0000..0x2_0000 => (0x1_0000, 0x1_0000),
            0x2_0000..0x8_0000 => (offset & !0x1_ffff, 0x2_0000),
            _ => return None,
        };
        Some(Region {
            offset: start,
            size,
        })
    }

    fn prepared(layout: Option<&str>, images: &[(&str, u64, usize)]) -> Prepared {
        let definition = layout.map(|text| Layout::from_toml(text).unwrap());
        Prepared {
            layout: definition.as_ref().map(|layout| layout.resolve().unwrap()),
            definition,
            images: images
                .iter()
                .map(|&(label, offset, size)| PreparedImage {
                    label: label.into(),
                    partition: Some(label.into()),
                    offset,
                    bytes: alloc::vec![0xA5; size],
                    placement: ImagePlacement::Offset,
                    format: SourceFormat::Binary,
                    data_regions: None,
                })
                .collect(),
            erase: Vec::new(),
            warnings: Vec::new(),
        }
    }

    /// The partition `application` at 0x20000 with the size `size`, then `storage` at
    /// `second_offset`.
    fn layout(size: &str, second_offset: &str) -> String {
        alloc::format!(
            r#"
[flash]
size = "512 KiB"
alignment = "16 KiB"
base-address = 0x0800_0000

[[partition]]
name = "application"
role = "firmware"
offset = 0x20000
size = "{size}"

[[partition]]
name = "storage"
role = "storage"
offset = {second_offset}
size = "64 KiB"
"#
        )
    }

    fn image(length: usize) -> Prepared {
        prepared(None, &[("application", 0x2_0000, length)])
    }

    /// `text` as the layout, with an image of `length` bytes at the start of `application`.
    fn with_layout(text: &str, length: usize) -> Prepared {
        prepared(Some(text), &[("application", 0x2_0000, length)])
    }

    #[test]
    fn a_partition_that_starts_in_the_page_of_the_end_of_an_image_is_refused() {
        // The image is half of its partition: it ends at 0x28000, and the page ends at 0x40000.
        let text = layout("64 KiB", "0x30000");
        let error = check_pages(&with_layout(&text, 0x8000), page, dfu_error).unwrap_err();
        assert_eq!(error.class(), ErrorClass::Input);
        let message = error.to_string();
        assert!(message.contains("\"application\""), "{message}");
        assert!(message.contains("\"storage\""), "{message}");
        assert!(message.contains("0x20000..0x40000"), "{message}");
        assert!(message.contains("0x08020000..0x08040000"), "{message}");
    }

    #[test]
    fn an_image_that_fills_its_partition_in_a_shared_page_is_refused() {
        // The image ends at 0x30000, where `storage` starts, in the middle of the page.
        let text = layout("64 KiB", "0x30000");
        assert!(check_pages(&with_layout(&text, 0x1_0000), page, dfu_error).is_err());
    }

    #[test]
    fn an_image_that_ends_at_the_end_of_a_page_hurts_nothing() {
        // The partition is the whole page 0x20000..0x40000, and `storage` starts at its end.
        let text = layout("128 KiB", "0x40000");
        assert!(check_pages(&with_layout(&text, 0x2_0000), page, dfu_error).is_ok());
    }

    #[test]
    fn a_gap_before_the_next_partition_does_not_protect_it() {
        // The image is short, and 0x30000 is still in the page that the end of the image erases.
        let text = layout("64 KiB", "0x30000");
        assert!(check_pages(&with_layout(&text, 0x100), page, dfu_error).is_err());
        // A partition on the next page is safe, however short the image.
        let text = layout("128 KiB", "0x40000");
        assert!(check_pages(&with_layout(&text, 0x100), page, dfu_error).is_ok());
    }

    #[test]
    fn a_page_that_is_not_erased_gives_no_check() {
        let text = layout("64 KiB", "0x30000");
        assert!(check_pages(&with_layout(&text, 0x1_0000), |_| None, dfu_error).is_ok());
    }

    #[test]
    fn no_layout_gives_no_check() {
        assert!(check_pages(&image(0x1_0000), page, dfu_error).is_ok());
    }

    #[test]
    fn a_flip_board_passes_the_usb_check() {
        let manifest = Manifest::parse(
            "[[board]]\nidentifier = \"mega2560-usb-bridge\"\nprotocol = \"flip\"\nchip = \"atmega16u2\"\nreset = \"none\"\n",
        )
        .unwrap();
        let selection = Selection {
            protocol: Protocol::Flip,
            boards: alloc::vec![&manifest.boards[0]],
            reset: None,
        };
        assert_eq!(
            single_board(&selection).unwrap().identifier,
            "mega2560-usb-bridge"
        );
    }

    #[test]
    fn an_empty_image_is_not_checked() {
        let text = layout("64 KiB", "0x30000");
        assert!(check_pages(&with_layout(&text, 0), page, dfu_error).is_ok());
    }
}

#[cfg(all(test, feature = "flip"))]
mod flip_tests {
    use super::*;
    use crate::flash::prepare::{ImagePlacement, PreparedImage, SourceFormat};
    use alloc::string::ToString;
    use alloc::vec;
    use alloc::vec::Vec;
    use nanoflash_layout::layout::Layout;

    const LAYOUT: &str = r#"
[flash]
size = "16 KiB"
alignment = "128 B"

[[partition]]
name = "application"
role = "firmware"
offset = 0
size = "12 KiB"

[[partition]]
name = "bootloader"
role = "bootloader"
offset = 0x3000
size = "4 KiB"
"#;

    const SHARED_LAYOUT: &str = r#"
[flash]
size = "16 KiB"
alignment = "128 B"

[[partition]]
name = "application"
role = "firmware"
offset = 0
size = "8 KiB"

[[partition]]
name = "settings"
role = "storage"
size = "4 KiB"

[[partition]]
name = "bootloader"
role = "bootloader"
offset = 0x3000
size = "4 KiB"
"#;

    fn prepared(layout: &str, partition: Option<&str>) -> Prepared {
        let definition = Layout::from_toml(layout).unwrap();
        Prepared {
            layout: Some(definition.resolve().unwrap()),
            definition: Some(definition),
            images: partition
                .map(|name| PreparedImage {
                    label: name.to_string(),
                    partition: Some(name.to_string()),
                    offset: 0,
                    bytes: vec![0xa5; 300],
                    placement: ImagePlacement::Partition,
                    format: SourceFormat::Binary,
                    data_regions: None,
                })
                .into_iter()
                .collect(),
            erase: Vec::new(),
            warnings: Vec::new(),
        }
    }

    #[test]
    fn a_layout_with_the_application_and_bootloader_is_accepted() {
        assert!(check_flip_layout(&prepared(LAYOUT, Some("application"))).is_ok());
    }

    #[test]
    fn a_partition_in_the_application_region_that_no_image_writes_is_refused() {
        let error = check_flip_layout(&prepared(SHARED_LAYOUT, Some("application"))).unwrap_err();
        assert_eq!(error.class(), ErrorClass::Input);
        assert!(matches!(error, Error::Flip { .. }));
        let message = error.to_string();
        assert!(message.contains("\"settings\""), "{message}");
        assert!(message.contains("0x2000..0x3000"), "{message}");
        assert!(message.contains("0x0..0x3000"), "{message}");
    }

    #[test]
    fn a_layout_without_an_image_is_refused() {
        let error = check_flip_layout(&prepared(LAYOUT, None)).unwrap_err();
        assert!(error.to_string().contains("\"application\""), "{error}");
    }

    #[test]
    fn a_layout_with_no_layout_file_gives_no_check() {
        let prepared = Prepared {
            layout: None,
            definition: None,
            images: Vec::new(),
            erase: Vec::new(),
            warnings: Vec::new(),
        };
        assert!(check_flip_layout(&prepared).is_ok());
    }
}
