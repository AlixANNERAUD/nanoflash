//! Reading the flash of a board: a backup before flashing.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use serde::Serialize;

use super::prepare::{Warning, read_layout, resolve};
use super::{
    ImageSource, Selection, Session, bootloader_devices, connect, report, reset,
    reset_after_failure, select,
};
use crate::backend::{
    Backend, BackendOptions, Backends, ChipInformation, Progress, ReadSink, Region, Stage,
};
use nanoflash_backend::error::Error;
use nanoflash_layout::layout::{Layout, ResolvedLayout};
#[cfg(feature = "samba")]
use nanoflash_layout::manifest::Protocol;
use nanoflash_layout::manifest::{Board, Manifest};
use nanoflash_layout::transport::{PortProvider, SerialPort};

/// What to read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReadRange {
    /// The whole flash: the size the chip reports, else the flash size of the layout.
    Flash,
    /// A partition of the layout of the board, placed for the flash the chip reports.
    Partition(String),
    /// A range by flash offset and size.
    Region(Region),
}

/// How to read the flash of a board.
#[derive(Debug, Clone)]
pub struct ReadOptions {
    /// The board of the manifest, when the device cannot tell.
    pub board_identifier: Option<String>,
    /// What to read.
    pub range: ReadRange,
    /// How to connect.
    pub backend: BackendOptions,
}

/// What [`read`] reads the layout through, reports to and stores the bytes in.
pub struct ReadHooks<'h, S: ImageSource> {
    /// Reads the layout the manifest names; asked only when the range is a partition, or when
    /// the chip does not report the size of its flash.
    pub source: &'h mut S,
    /// Receives progress events and messages.
    pub progress: &'h mut dyn Progress,
    /// Receives the bytes read, in order of offset.
    pub sink: &'h mut dyn ReadSink,
}

/// What [`read`] did.
#[derive(Debug, Clone, Serialize)]
pub struct ReadReport {
    /// The identifier of the board read.
    pub board: String,
    /// What the backend found out about the chip.
    pub chip: ChipInformation,
    /// The partition read, when the range was one.
    pub partition: Option<String>,
    /// The flash offset of the first byte read.
    pub offset: u64,
    /// The number of bytes read.
    pub size: u64,
    /// What the user may want to know.
    pub warnings: Vec<Warning>,
}

/// The layout of `board` and its places on the flash `chip` reports, with the warning for a chip
/// that reports no flash size.
fn layout_for_chip(
    definition: &Layout,
    resolved: ResolvedLayout,
    chip: &ChipInformation,
) -> Result<(ResolvedLayout, Vec<Warning>), Error> {
    let Some(minimum) = resolved.minimum_flash_size else {
        return Ok((resolved, Vec::new()));
    };
    let Some(detected) = chip.flash_size else {
        let warning = Warning::FlashSizeNotDetected {
            minimum_flash_size: minimum,
        };
        return Ok((resolved, alloc::vec![warning]));
    };
    if detected < minimum {
        return Err(Error::FlashTooSmall {
            layout: minimum,
            detected,
        });
    }
    if detected == minimum {
        return Ok((resolved, Vec::new()));
    }
    Ok((resolve(definition, Some(detected))?, Vec::new()))
}

/// The error of a partition that the layout of `board` does not have.
pub(super) fn missing_partition(
    board: &Board,
    layout: Option<&ResolvedLayout>,
    name: &str,
) -> Error {
    Error::ReadPartition {
        board: board.identifier.clone(),
        partition: name.into(),
        known: layout
            .map(|layout| {
                layout
                    .partitions
                    .iter()
                    .map(|partition| partition.definition.name.clone())
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// The partition and the range that a refused read names. A region gives its range. A partition
/// gives its addresses when `layout` has it and they do not depend on the flash of the device.
/// The whole flash gives no range.
fn refused_scope(
    range: &ReadRange,
    layout: Option<&ResolvedLayout>,
) -> (Option<String>, Option<(u64, u64)>) {
    match range {
        ReadRange::Region(region) => (
            None,
            Some((region.offset, region.offset.saturating_add(region.size))),
        ),
        ReadRange::Partition(name) => {
            let fixed = layout
                .and_then(|layout| layout.partition(name))
                .filter(|found| !found.moves_with_flash && !found.grows_with_flash)
                .and_then(|found| Some((found.offset, found.offset.checked_add(found.size)?)));
            (Some(name.clone()), fixed)
        }
        ReadRange::Flash => (None, None),
    }
}

/// The refusal of a read that the boards of the selection already tell: every candidate board has
/// a chip whose bootloader has no read command (the Nano 33 BLE). Connecting would reset the board
/// into its bootloader and back to say the same. A chip in secure download mode is refused after
/// the connection, because the chip tells the mode: `read_connected` refuses it before it asks for
/// a layout or the flash size.
///
/// `layout` is the layout of the only candidate board, read for a partition. It gives the
/// addresses of the partition when they do not depend on the flash of the device.
#[cfg(feature = "samba")]
fn refused_before_connecting(
    selection: &Selection<'_>,
    range: &ReadRange,
    layout: Option<&ResolvedLayout>,
) -> Option<Error> {
    let (partition, range) = refused_scope(range, layout);
    if selection.protocol == Protocol::Samba {
        let mut chips = selection
            .boards
            .iter()
            .map(|board| nanoflash_samba::chip_without_flash_read(&board.chip));
        if let Some(Some(chip)) = chips.next()
            && chips.all(|other| other == Some(chip))
        {
            return Some(Error::ReadNotSupported {
                protocol: Protocol::Samba,
                chip: Some(chip.into()),
                secure_download_mode: false,
                partition,
                range,
            });
        }
    }
    None
}

/// Reads the flash of the board `manifest` has for the device on `port`, which `provider` can
/// reopen, and hands the bytes to `hooks.sink`.
///
/// The board is chosen as [`flash`](super::flash) chooses it. The range is checked against the
/// flash the chip reports, and a partition of a layout with `size = "detect"` is placed for that
/// flash. The bootloader area can be read: the limits of the flash the bootloader writes do not
/// apply. Once connected, the board is reset into its application whether the read succeeds or
/// not. Nothing is erased or written.
pub async fn read<P: PortProvider, S: ImageSource>(
    manifest: &Manifest,
    port: P::Port,
    provider: &mut P,
    hooks: ReadHooks<'_, S>,
    options: &ReadOptions,
) -> Result<ReadReport, Error> {
    let ReadHooks {
        source,
        progress,
        sink,
    } = hooks;
    let identity = port.identity();
    let selection = select(
        manifest,
        identity.as_ref(),
        options.board_identifier.as_deref(),
    )?;
    // The layout of a single candidate board gives the addresses of a partition for a refusal,
    // and names a partition that the board lacks, before the device is touched.
    let early = match (&options.range, selection.boards.as_slice()) {
        (ReadRange::Partition(_), [board]) => read_layout(board, source).await,
        _ => Ok(None),
    };
    // A board that cannot read at all is the first thing to tell, before a layout that does not
    // load and before a missing partition.
    #[cfg(feature = "samba")]
    {
        let placed = early.as_ref().ok().and_then(Option::as_ref);
        let placed = placed.map(|(_, resolved)| resolved);
        if let Some(error) = refused_before_connecting(&selection, &options.range, placed) {
            return Err(error);
        }
    }
    let early = early?;
    let early_resolved = early.as_ref().map(|(_, resolved)| resolved);
    if let (ReadRange::Partition(name), [board]) = (&options.range, selection.boards.as_slice())
        && early_resolved.is_none_or(|resolved| resolved.partition(name).is_none())
    {
        return Err(missing_partition(board, early_resolved, name));
    }
    let mut backend_options = options.backend.clone();
    if backend_options.bootloader_devices.is_empty() {
        backend_options.bootloader_devices = bootloader_devices(&selection.boards);
    }
    let mut backend = Backends::new(
        selection.protocol,
        port,
        provider,
        selection.reset.clone(),
        &backend_options,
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

/// Connects `backend`, reads and resets it into its application, whether the read succeeds or
/// not. `read` and `read_usb` share it.
pub(super) async fn run_read<B: Session, S: ImageSource>(
    backend: &mut B,
    selection: &Selection<'_>,
    early: Option<(Layout, ResolvedLayout)>,
    hooks: ReadHooks<'_, S>,
    options: &ReadOptions,
) -> Result<ReadReport, Error> {
    let ReadHooks {
        source,
        progress,
        sink,
    } = hooks;
    let chip = connect(backend, progress).await?;
    let outcome = read_connected(
        backend,
        selection,
        early,
        chip,
        ReadHooks {
            source,
            progress: &mut *progress,
            sink,
        },
        options,
    )
    .await;
    match outcome {
        Ok(mut read) => {
            // The bytes are complete: a board that stays in its bootloader is a warning, not a
            // failure that would make the caller drop them.
            if let Err(reset_error) = reset(backend, progress).await {
                let warning = Warning::ResetFailed {
                    message: reset_error.to_string(),
                };
                progress.message(&warning.to_string());
                read.warnings.push(warning);
            }
            Ok(read)
        }
        Err(error) => {
            reset_after_failure(backend, progress).await;
            Err(error)
        }
    }
}

/// The part of [`read`] between connecting and resetting into the application.
async fn read_connected<B: Backend, S: ImageSource>(
    backend: &mut B,
    selection: &Selection<'_>,
    early: Option<(Layout, ResolvedLayout)>,
    chip: ChipInformation,
    hooks: ReadHooks<'_, S>,
    options: &ReadOptions,
) -> Result<ReadReport, Error> {
    let ReadHooks {
        source,
        progress,
        sink,
    } = hooks;
    let board = selection.pick(&chip.chip)?;
    // A chip in secure download mode reports no flash size, so the checks below would ask for a
    // layout first and refuse for another reason. No layout changes the answer: tell it now.
    if chip.secure_download_mode {
        let layout = early.as_ref().map(|(_, resolved)| resolved);
        let (partition, range) = refused_scope(&options.range, layout);
        return Err(Error::ReadNotSupported {
            protocol: chip.protocol,
            chip: Some(chip.chip),
            secure_download_mode: true,
            partition,
            range,
        });
    }
    let needs_layout =
        matches!(options.range, ReadRange::Partition(_)) || chip.flash_size.is_none();
    let layout = match early {
        Some(layout) => Some(layout),
        None if needs_layout => read_layout(board, source).await?,
        None => None,
    };
    let mut warnings = Vec::new();
    let layout = match layout {
        Some((definition, resolved)) => {
            let (resolved, found) = layout_for_chip(&definition, resolved, &chip)?;
            for warning in &found {
                progress.message(&warning.to_string());
            }
            warnings = found;
            Some(resolved)
        }
        None => None,
    };
    if let (Some(layout), Some(detected)) = (&layout, chip.flash_size)
        && layout.flash.size > detected
    {
        return Err(Error::FlashTooSmall {
            layout: layout.flash.size,
            detected,
        });
    }
    let flash_size = chip
        .flash_size
        .or(layout.as_ref().map(|layout| layout.flash.size))
        .ok_or(Error::UnknownFlashSize)?;
    let (offset, size, partition) = match &options.range {
        ReadRange::Flash => (0, flash_size, None),
        ReadRange::Partition(name) => {
            let found = layout
                .as_ref()
                .and_then(|layout| layout.partition(name))
                .ok_or_else(|| missing_partition(board, layout.as_ref(), name))?;
            (found.offset, found.size, Some(name.clone()))
        }
        ReadRange::Region(region) => (region.offset, region.size, None),
    };
    let end = offset.checked_add(size).ok_or(Error::OutOfRange {
        what: "read size".into(),
        value: size,
    })?;
    if end > flash_size {
        return Err(Error::ReadOutsideFlash {
            start: offset,
            end,
            flash_size,
        });
    }
    report(progress, Stage::Reading, offset, 0, size);
    backend
        .read(Region { offset, size }, sink, progress)
        .await
        .map_err(|error| match error {
            // The backend refuses a range; the read named a partition, which the message names.
            Error::ReadNotSupported {
                protocol,
                chip,
                secure_download_mode,
                partition: None,
                range,
            } => Error::ReadNotSupported {
                protocol,
                chip,
                secure_download_mode,
                partition: partition.clone(),
                range,
            },
            other => other.during(|| format!("reading 0x{offset:x}..0x{end:x}")),
        })?;
    report(progress, Stage::Reading, offset, size, size);
    Ok(ReadReport {
        board: board.identifier.clone(),
        chip,
        partition,
        offset,
        size,
        warnings,
    })
}
