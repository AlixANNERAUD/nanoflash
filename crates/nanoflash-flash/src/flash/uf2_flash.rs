// The behaviour of UF2 bootloaders is in the UF2 specification, https://github.com/microsoft/uf2;
// written for nanoflash, no code taken from elsewhere.
//! Flashing a board through the drive of a UF2 bootloader.
//!
//! UF2 is not a [`Backend`](crate::backend::Backend): the bootloader restarts after the last
//! block of one file, so there is no sequence of erase, write and verify. The file is the whole
//! operation, and the drive that goes away is the only sign of success.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::time::Duration;

use nanoflash_backend::error::{Error, ErrorClass};
use nanoflash_layout::manifest::{Board, Manifest, Protocol};
use nanoflash_uf2::{
    BootloaderInformation, INFORMATION_FILE, INFORMATION_LIMIT, Uf2Error, Volume, VolumeProvider,
    decode,
};

use super::prepare::{Prepared, Warning, prepare};
use super::uf2_build::{Plan, file as uf2_file, plan as uf2_plan};
use super::{FlashReport, Hooks, ImageSource, WrittenImage};
use crate::backend::{ChipInformation, ProgressEvent, Stage};

/// The name of the file nanoflash writes to the drive. The bootloader reads blocks, not names.
pub const UF2_FILE_NAME: &str = "NANOFLASH.UF2";

/// How long to wait between two checks that the drive went away.
const POLL: Duration = Duration::from_millis(250);

/// How to flash a board through a UF2 drive.
#[derive(Debug, Clone)]
pub struct Uf2Options {
    /// The board of the manifest to flash, when the information file of the drive does not tell.
    pub board_identifier: Option<String>,
    /// Refused: a UF2 file writes the blocks it has, and an erase of the whole flash would
    /// destroy what the bootloader and the radio stack keep there.
    pub erase_all: bool,
    /// How long to wait for the drive to appear.
    pub find_timeout: Duration,
    /// How long to wait for the drive to go away once the file is written.
    pub restart_timeout: Duration,
}

impl Default for Uf2Options {
    fn default() -> Self {
        Uf2Options {
            board_identifier: None,
            erase_all: false,
            find_timeout: Duration::from_secs(2),
            restart_timeout: Duration::from_secs(10),
        }
    }
}

fn failure(class: ErrorClass, message: impl Into<String>) -> Error {
    Error::Uf2 {
        message: message.into(),
        class,
    }
}

fn from_uf2(error: Uf2Error) -> Error {
    let class = match error {
        Uf2Error::NoVolume { .. }
        | Uf2Error::SeveralVolumes { .. }
        | Uf2Error::Volume { .. }
        | Uf2Error::Flush { .. } => ErrorClass::Device,
        _ => ErrorClass::Input,
    };
    failure(class, error.to_string())
}

/// The board of `manifest` that the drive is for.
fn choose_board<'a>(
    manifest: &'a Manifest,
    options: &Uf2Options,
    information: &BootloaderInformation,
    drive: &str,
) -> Result<&'a Board, Error> {
    let uf2_boards: Vec<&Board> = manifest
        .boards
        .iter()
        .filter(|board| board.protocol == Protocol::Uf2)
        .collect();
    let detected = information.chip();
    if let Some(identifier) = &options.board_identifier {
        let board = uf2_boards
            .iter()
            .find(|board| &board.identifier == identifier)
            .copied()
            .ok_or_else(|| Error::UnknownBoard {
                identifier: identifier.clone(),
                known: uf2_boards
                    .iter()
                    .map(|board| board.identifier.clone())
                    .collect(),
            })?;
        // A chip written as `uf2:0x...` names a family, not a chip: nothing to compare.
        if let Some(chip) = detected
            && !board.chip.starts_with("uf2:")
            && !board.matches_chip(chip)
        {
            return Err(Error::WrongChip {
                detected: chip.to_string(),
                expected: alloc::vec![board.chip.clone()],
            });
        }
        return Ok(board);
    }
    // A board whose chip is `uf2:0x...` names a family, not a chip: it stays a candidate.
    let candidates: Vec<&Board> = match detected {
        Some(chip) => uf2_boards
            .iter()
            .filter(|board| board.chip.starts_with("uf2:") || board.matches_chip(chip))
            .copied()
            .collect(),
        None => uf2_boards,
    };
    match candidates.as_slice() {
        [board] => Ok(board),
        [] => Err(failure(
            ErrorClass::Input,
            format!(
                "no board of the manifest with the protocol uf2 suits the drive {drive} (Board-ID {}): name the board, or add one for this chip",
                information
                    .board_identifier
                    .as_deref()
                    .unwrap_or("not given")
            ),
        )),
        several if detected.is_some() => Err(Error::SeveralBoards {
            chip: detected.unwrap_or_default().to_string(),
            boards: several
                .iter()
                .map(|board| board.identifier.clone())
                .collect(),
        }),
        several => Err(Error::BoardRequired {
            boards: several
                .iter()
                .map(|board| board.identifier.clone())
                .collect(),
        }),
    }
}

/// Checks the file against the plan: decoding it again must give every segment back. This guards
/// the encoder; nothing is written when it fails.
fn check_file(file: &[u8], plan: &Plan) -> Result<(), Error> {
    let decoded = decode(file, Some(plan.family.identifier)).map_err(from_uf2)?;
    for (address, bytes) in &plan.segments {
        let end = address.saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        let found = decoded.segments.iter().any(|segment| {
            let segment_end = segment
                .address
                .saturating_add(u64::try_from(segment.data.len()).unwrap_or(u64::MAX));
            segment.address <= *address
                && segment_end >= end
                && usize::try_from(address - segment.address)
                    .ok()
                    .and_then(|from| segment.data.get(from..from.checked_add(bytes.len())?))
                    == Some(bytes.as_slice())
        });
        if !found {
            return Err(failure(
                ErrorClass::Input,
                format!(
                    "the UF2 file does not hold the data at 0x{address:x}: nothing was written"
                ),
            ));
        }
    }
    Ok(())
}

/// Flashes the board of `manifest` that the UF2 drive found by `provider` is for.
///
/// The board is the one `options.board_identifier` names, else the only board with the protocol
/// `uf2` whose chip is the one `INFO_UF2.TXT` of the drive names. Every image and erase entry is
/// read and checked, and the UF2 file is built and decoded again, before anything is written. An
/// erase entry becomes blocks of `0xFF`. The report says that nothing was verified: the bootloader
/// restarts after the last block, and the drive that goes away is the only sign that it took them.
pub async fn flash_uf2<V: VolumeProvider, S: ImageSource>(
    manifest: &Manifest,
    provider: &mut V,
    hooks: Hooks<'_, S>,
    options: &Uf2Options,
) -> Result<FlashReport, Error> {
    let Hooks {
        source,
        verifier,
        progress,
    } = hooks;
    if options.erase_all {
        return Err(failure(
            ErrorClass::Input,
            "a UF2 bootloader has no erase command, and a file that writes the whole flash would destroy the bootloader and what it keeps: name the regions to erase in the manifest",
        ));
    }
    progress.report(ProgressEvent {
        stage: Stage::Connecting,
        offset: 0,
        done: 0,
        total: 0,
    });
    let mut volume = provider
        .find(options.find_timeout)
        .await
        .map_err(from_uf2)?;
    let text = volume
        .read_file(INFORMATION_FILE, INFORMATION_LIMIT)
        .await
        .map_err(from_uf2)?
        .ok_or_else(|| {
            failure(
                ErrorClass::Device,
                format!(
                    "the drive {} has no {INFORMATION_FILE}: it is not a UF2 bootloader",
                    volume.name()
                ),
            )
        })?;
    let information = BootloaderInformation::parse(&text).map_err(from_uf2)?;
    let board = choose_board(manifest, options, &information, &volume.name())?;
    let prepared: Prepared = prepare(board, source, verifier).await?;
    let plan = uf2_plan(board, &prepared)?;
    let file = uf2_file(board, &plan)?;
    check_file(&file, &plan)?;

    let total = u64::try_from(file.len()).unwrap_or(u64::MAX);
    let mut warnings = prepared.warnings.clone();
    progress.flash_changing();
    let mut written = |done: usize| {
        progress.report(ProgressEvent {
            stage: Stage::Writing,
            offset: 0,
            done: u64::try_from(done).unwrap_or(u64::MAX),
            total,
        });
    };
    written(0);
    match volume.write_file(UF2_FILE_NAME, &file, &mut written).await {
        Ok(()) => {}
        // Only a failed flush can mean that the bootloader took every block and restarted. Any
        // other error means that the file did not reach the drive, whether or not the drive is
        // still there.
        Err(error @ Uf2Error::Flush { .. }) if !volume.is_present().await => {
            warnings.push(Warning::Uf2WriteEndedWithError {
                message: error.to_string(),
            });
        }
        Err(error) => return Err(from_uf2(error)),
    }
    progress.report(ProgressEvent {
        stage: Stage::Resetting,
        offset: 0,
        done: 0,
        total: 0,
    });
    let mut waited = Duration::ZERO;
    while volume.is_present().await {
        if waited >= options.restart_timeout {
            return Err(failure(
                ErrorClass::Device,
                format!(
                    "the drive {} is still there {} seconds after the file was written: the bootloader did not take the file; check that the family and the addresses of the images are right for the board",
                    volume.name(),
                    options.restart_timeout.as_secs()
                ),
            ));
        }
        volume.sleep(POLL).await;
        waited += POLL;
    }
    warnings.push(Warning::NotVerifiedUf2);
    Ok(FlashReport {
        board: board.identifier.clone(),
        chip: ChipInformation {
            protocol: Protocol::Uf2,
            chip: information.chip().unwrap_or(&board.chip).to_string(),
            // The bootloader does not tell the size of the flash: the size of the layout is not
            // the size of the chip.
            flash_size: None,
            secure_download_mode: false,
            usb: None,
            writable_from: None,
            writable_to: None,
            erases_to_end: false,
        },
        images: prepared
            .images
            .iter()
            .map(|image| WrittenImage {
                label: image.label.clone(),
                offset: image.offset,
                size: u64::try_from(image.bytes.len()).unwrap_or(u64::MAX),
            })
            .collect(),
        verified: false,
        warnings,
    })
}
