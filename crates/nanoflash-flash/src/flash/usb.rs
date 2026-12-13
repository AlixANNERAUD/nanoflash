//! Flashing, reading and detecting a board over USB: the DFU backend.
//!
//! A USB device is not a serial port, so these functions take a device and a provider of the USB
//! traits of `nanoflash::transport`. They run the same sequence as `flash` and `read`: the images
//! are read and checked before the device is touched, and the board is reset into its application
//! at the end.
//!
//! DFU cannot read the chip of a board, so the manifest must name one board: by the USB identity
//! of the device, or with `board_identifier`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use nanoflash_backend::error::{Error, ErrorClass};
use nanoflash_dfu::{DfuBackend, DfuOptions};
use nanoflash_layout::manifest::{Manifest, Protocol};
use nanoflash_layout::transport::{DeviceFilter, UsbDevice, UsbProvider};

use super::prepare::{Prepared, Warning, read_layout};
use super::read::{missing_partition, run_read};
use super::{
    FlashOptions, FlashReport, Hooks, ImageSource, ReadHooks, ReadOptions, ReadRange, ReadReport,
    Selection, Session, bootloader_devices, prepare, reset, run_flash, select,
};
use crate::backend::{BackendOptions, ChipInformation, Progress, Region, Stage};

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
        check_pages(prepared, |offset| self.erased_page_at(offset))
    }

    fn failed_reset_is_warning(&self) -> bool {
        true
    }
}

fn input_error(message: String) -> Error {
    Error::Dfu {
        message,
        class: ErrorClass::Input,
    }
}

/// Refuses a layout in which writing an image erases the start of another partition.
///
/// A DfuSe device erases whole pages, and the backend erases the last page of an image whole. A
/// partition that starts after the end of an image, in the same page, would lose its first bytes.
/// The image of that partition cannot repair this: it must start on a page, so it cannot start
/// where the partition starts. `erased_page_at` gives the page that holds a flash offset, as the
/// backend erases it; it gives `None` for a device without pages and for a page that is not
/// erased.
fn check_pages(
    prepared: &Prepared,
    erased_page_at: impl Fn(u64) -> Option<Region>,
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
            return Err(input_error(format!(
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

/// The only board that the selection holds. DFU cannot read the chip of a device, so several
/// candidates cannot be told apart after the connection.
fn single_board<'m>(
    selection: &Selection<'m>,
) -> Result<&'m nanoflash_layout::manifest::Board, Error> {
    if selection.protocol != Protocol::Dfu {
        let board = selection
            .boards
            .first()
            .map(|board| board.identifier.as_str());
        return Err(input_error(format!(
            "the board \"{}\" has the protocol {}: a USB device is flashed with the protocol dfu, and a serial port with the other protocols",
            board.unwrap_or(""),
            selection.protocol
        )));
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
/// identity of the device. It has the protocol `dfu`. Its images are read and checked before the
/// device is touched. After the connection, the layout is checked against the pages that the
/// device reports: writing an image must not erase the start of another partition (a page is
/// erased whole). Once connected, the board is reset into its application whether flashing
/// succeeds or not; a board that stays in its bootloader after a good flash is a warning.
///
/// `options.erase_all` erases the pages that the device lets the host write, page by page. It
/// never sends the command that erases the whole memory.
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
    let mut backend = DfuBackend::new(
        device,
        provider,
        selection.reset.clone(),
        dfu_options(board, &options.backend, base_address),
    )?;
    run_flash(
        &mut backend,
        &selection,
        Some(prepared),
        Hooks {
            source,
            verifier,
            progress,
        },
        options,
    )
    .await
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
    // of the device, whatever the range is, and the offsets of a partition to read.
    let early = read_layout(board, source).await?;
    let resolved = early.as_ref().map(|(_, resolved)| resolved);
    if let ReadRange::Partition(name) = &options.range
        && resolved.is_none_or(|resolved| resolved.partition(name).is_none())
    {
        return Err(missing_partition(board, resolved, name));
    }
    let base_address = resolved.map(|resolved| resolved.flash.base_address);
    let mut backend = DfuBackend::new(
        device,
        provider,
        selection.reset.clone(),
        dfu_options(board, &options.backend, base_address),
    )?;
    run_read(
        &mut backend,
        &selection,
        early,
        ReadHooks {
            source,
            progress,
            sink,
        },
        options,
    )
    .await
}

/// Connects to the USB device `device` and tells what it is. Nothing is transferred.
///
/// A device that runs its application is detached into the DFU mode to be identified, and the
/// function resets it into its application afterwards: a failed reset is a message and the chip is
/// returned. A device that was in the DFU mode already, as a board that the user started with its
/// BOOT0 button, stays in the DFU mode.
///
/// DFU cannot read the chip of a device: the chip is `stm32` for a DfuSe device (the system
/// bootloader of an STM32 chip) and `dfu` for a DFU 1.1 device. The flash size comes from the
/// memory layout string of a DfuSe device. `options.bootloader_devices` lists the USB identities
/// that the device shows in the DFU mode, for an application that has to be detached.
pub async fn detect_usb<U: UsbProvider>(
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

#[cfg(test)]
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

    fn layout(second_offset: &str) -> String {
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
size = "64 KiB"

[[partition]]
name = "storage"
role = "storage"
offset = {second_offset}
size = "64 KiB"
"#
        )
    }

    #[test]
    fn a_partition_that_starts_in_the_page_of_the_end_of_an_image_is_refused() {
        let text = layout("0x30000");
        let prepared = prepared(Some(&text), &[("application", 0x2_0000, 0x1_0000)]);
        let error = check_pages(&prepared, page).unwrap_err();
        assert_eq!(error.class(), ErrorClass::Input);
        let message = error.to_string();
        assert!(message.contains("\"application\""), "{message}");
        assert!(message.contains("\"storage\""), "{message}");
        assert!(message.contains("0x20000..0x40000"), "{message}");
        assert!(message.contains("0x08020000..0x08040000"), "{message}");
    }

    #[test]
    fn an_image_that_ends_at_the_end_of_a_page_hurts_nothing() {
        let text = layout("0x40000");
        // The last byte is at 0x3ffff, in the page 0x20000..0x40000, which ends where the next
        // partition starts.
        let prepared = prepared(Some(&text), &[("application", 0x2_0000, 0x2_0000)]);
        assert!(check_pages(&prepared, page).is_ok());
    }

    #[test]
    fn an_image_that_fills_its_partition_in_a_shared_page_is_refused() {
        // The partition is 64 KiB, so the image ends at 0x30000, where the next partition
        // starts, in the middle of the page.
        let text = layout("0x30000");
        let prepared = prepared(Some(&text), &[("application", 0x2_0000, 0x1_0000)]);
        assert!(check_pages(&prepared, page).is_err());
    }

    #[test]
    fn a_gap_before_the_next_partition_does_not_protect_it() {
        let text = layout("0x30000");
        // The image is short, and 0x30000 is still in the page that the end of the image erases.
        let prepared = prepared(Some(&text), &[("application", 0x2_0000, 0x100)]);
        assert!(check_pages(&prepared, page).is_err());
        // A partition on the next page is safe, however short the image.
        let text = layout("0x40000");
        let prepared = prepared_for(&text);
        assert!(check_pages(&prepared, page).is_ok());
    }

    fn prepared_for(text: &str) -> Prepared {
        prepared(Some(text), &[("application", 0x2_0000, 0x100)])
    }

    #[test]
    fn a_page_that_is_not_erased_gives_no_check() {
        let text = layout("0x30000");
        let prepared = prepared(Some(&text), &[("application", 0x2_0000, 0x1_0000)]);
        assert!(check_pages(&prepared, |_| None).is_ok());
    }

    #[test]
    fn no_layout_gives_no_check() {
        let prepared = prepared(None, &[("application", 0x2_0000, 0x1_0000)]);
        assert!(check_pages(&prepared, page).is_ok());
    }

    #[test]
    fn an_empty_image_is_not_checked() {
        let text = layout("0x30000");
        let prepared = prepared(Some(&text), &[("application", 0x2_0000, 0)]);
        assert!(check_pages(&prepared, page).is_ok());
    }
}
