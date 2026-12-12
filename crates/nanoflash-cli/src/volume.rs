//! `nanoflash flash` for a board with a UF2 bootloader: the images go to its drive as one file.

use crate::ProgressFormat;
use crate::device::{Reporter, choose_port, progress_format};
use crate::output::Failure;
use crate::source::FileSource;
use nanoflash::backend::Progress;
use nanoflash::flash::{
    FlashReport, Hooks, Uf2Options, VOLUME_TIMEOUT_AFTER_TOUCH, flash_uf2, image_build_uf2,
    touch_for_volume,
};
use nanoflash::manifest::{Board, Manifest, Protocol, ResetSequence};
use nanoflash::native::{NativeSerialPort, NativeVolumeProvider};
use nanoflash::quantity;
use nanoflash::transport::DeviceFilter;
use nanoflash::uf2::VolumeProvider;
use std::path::Path;
use std::time::Duration;

/// The baud rate the port of a sketch is opened at before the touch.
const OPEN_BAUD_RATE: u32 = 115_200;

pub struct VolumeArguments<'a> {
    pub manifest: Manifest,
    pub source: FileSource,
    pub volume: Option<&'a Path>,
    pub port: Option<&'a str>,
    pub board_identifier: Option<&'a str>,
    pub erase_all: bool,
    pub progress: Option<ProgressFormat>,
    pub json: bool,
}

/// The boards of `manifest` that `board_identifier` allows.
fn candidates<'a>(manifest: &'a Manifest, board_identifier: Option<&str>) -> Vec<&'a Board> {
    manifest
        .boards
        .iter()
        .filter(|board| board_identifier.is_none_or(|identifier| board.identifier == identifier))
        .collect()
}

/// Whether `flash` writes through a UF2 drive: a directory is given, or every board that the
/// command may flash has the protocol `uf2`.
pub fn is_volume_flash(
    manifest: &Manifest,
    board_identifier: Option<&str>,
    volume: Option<&Path>,
) -> bool {
    let boards = candidates(manifest, board_identifier);
    volume.is_some()
        || (!boards.is_empty() && boards.iter().all(|board| board.protocol == Protocol::Uf2))
}

/// Refuses `command` for a board with the protocol `uf2`: it has a drive and no serial protocol,
/// so nanoflash cannot read it back or run its application. Every other board passes.
pub fn refuse_for_uf2(
    manifest: &Manifest,
    board_identifier: Option<&str>,
    command: &str,
) -> Result<(), Failure> {
    let boards = candidates(manifest, board_identifier);
    match boards.as_slice() {
        [board, ..] if boards.iter().all(|board| board.protocol == Protocol::Uf2) => {
            Err(Failure::Input(format!(
                "`{command}` does not work with the board \"{}\": its protocol is uf2, a UF2 bootloader shows a drive and has no serial protocol, so nanoflash cannot read the flash back, detect the chip or run the application; use `nanoflash flash`",
                board.identifier
            )))
        }
        _ => Ok(()),
    }
}

/// Asks the sketch on the serial port of a board with `uf2-touch-1200` to restart into its
/// bootloader, unless a drive is there already. Returns whether it touched.
///
/// Without a serial port to touch, nothing happens: the search for the drive then tells what to
/// do. A port that `--port` names and that does not open is an error.
fn touch(
    arguments: &VolumeArguments<'_>,
    provider: &mut NativeVolumeProvider,
    progress: &mut dyn Progress,
) -> Result<bool, Failure> {
    let boards = candidates(&arguments.manifest, arguments.board_identifier);
    let touching: Vec<&&Board> = boards
        .iter()
        .filter(|board| board.reset == Some(ResetSequence::Uf2Touch1200))
        .collect();
    if touching.is_empty() || pollster::block_on(provider.find(Duration::ZERO)).is_ok() {
        return Ok(false);
    }
    let filters: Vec<DeviceFilter> = touching
        .iter()
        .flat_map(|board| &board.application_devices)
        .cloned()
        .collect();
    let path = match arguments.port {
        Some(port) => port.to_string(),
        None if filters.is_empty() => return Ok(false),
        None => match choose_port(None, &filters) {
            Ok(path) => path,
            Err(_) => return Ok(false),
        },
    };
    let mut port = NativeSerialPort::open(&path, OPEN_BAUD_RATE)
        .map_err(|error| Failure::Error(error.into()))?;
    progress.message(&format!("touching {path} at 1200 baud"));
    pollster::block_on(touch_for_volume(&mut port)).map_err(Failure::Error)?;
    drop(port);
    Ok(true)
}

/// Checks the images before the touch, when the board is known and the touch restarts the board:
/// a board that restarted into its bootloader for an image that is wrong stays there until the
/// user presses a button. `flash_uf2` reads and checks the images again once it has the drive.
fn check_before_touch(arguments: &mut VolumeArguments<'_>) -> Result<(), Failure> {
    let boards = candidates(&arguments.manifest, arguments.board_identifier);
    let [board] = boards.as_slice() else {
        return Ok(());
    };
    if board.reset != Some(ResetSequence::Uf2Touch1200) {
        return Ok(());
    }
    let identifier = board.identifier.clone();
    pollster::block_on(image_build_uf2(
        &arguments.manifest,
        Some(&identifier),
        &mut arguments.source,
        &mut (),
        None,
    ))
    .map(drop)
    .map_err(Failure::Error)
}

/// Flashes a UF2 board and returns the sentences to print.
pub fn flash_command(mut arguments: VolumeArguments<'_>) -> Result<String, Failure> {
    let mut provider = match arguments.volume {
        Some(directory) => NativeVolumeProvider::at(directory),
        None => NativeVolumeProvider::new(),
    };
    let mut reporter = Reporter::new(progress_format(arguments.progress, arguments.json));
    let mut options = Uf2Options {
        board_identifier: arguments.board_identifier.map(String::from),
        erase_all: arguments.erase_all,
        ..Uf2Options::default()
    };
    check_before_touch(&mut arguments)?;
    if touch(&arguments, &mut provider, &mut reporter)? {
        options.find_timeout = VOLUME_TIMEOUT_AFTER_TOUCH;
    }
    let report = pollster::block_on(flash_uf2(
        &arguments.manifest,
        &mut provider,
        Hooks {
            source: &mut arguments.source,
            verifier: &mut (),
            progress: &mut reporter,
        },
        &options,
    ))
    .map_err(Failure::Error)?;
    Ok(crate::device::flash_output(&report, arguments.json))
}

/// The sentences `flash` prints for the report of a UF2 board.
pub fn report_text(report: &FlashReport) -> String {
    let mut text = format!("flashed {} ({})\n", report.board, report.chip.chip);
    for image in &report.images {
        text.push_str(&format!(
            "  {:#x}  {}  {}\n",
            image.offset,
            image.label,
            quantity::format(image.size)
        ));
    }
    text.push_str("accepted by the bootloader (a UF2 bootloader cannot be read back)\n");
    text
}
