//! `nanoflash layout`: checking a layout and writing the files derived from it.

use crate::Format;
use crate::board::{self, BoardChoice};
use crate::output::{self, Failure};
use crate::source;
use nanoflash::error::Error;
use nanoflash::flash::{
    ElfError, ElfWindow, IntelHexError, Warning, decode_elf, decode_intel_hex, is_avr_elf,
    is_elf_image, is_intel_hex, prepare,
};
use nanoflash::layout::{ImageSize, Layout, LayoutErrors, ResolvedLayout};
use nanoflash::manifest::{Board, Manifest};
use nanoflash::quantity;
use nanoflash::table::{TableError, espressif, linker, mbr};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Read the layout at `path` and resolve it, for `flash_size` when given (a layout whose flash
/// size is "detect"), else for its own flash size (the minimum of a "detect" layout).
pub fn load(path: &Path, flash_size: Option<&str>) -> Result<ResolvedLayout, Failure> {
    let flash_size = flash_size
        .map(|text| {
            quantity::parse(text)
                .map_err(|error| Failure::Input(format!("bad --flash-size: {error}")))
        })
        .transpose()?;
    let text = fs::read_to_string(path)
        .map_err(|error| Failure::Input(format!("cannot read {}: {error}", path.display())))?;
    let layout = Layout::from_toml(&text)
        .map_err(|error| Failure::Input(format!("{}: {error}", path.display())))?;
    layout
        .resolve_for(flash_size)
        .map_err(|LayoutErrors(errors)| Failure::Layout(errors))
}

/// The size of the image of an `--image` argument: its file, or its decoded span for Intel HEX
/// (`.hex`) and ELF files (found by their content), which may span at most the flash of `layout`
/// and must start where their partition does (the base address of the flash plus the offset of
/// the partition). A binary file is measured, not read. The warning is that of `prepare`: the
/// segments of an ELF file that are not written.
fn image_size(
    argument: &str,
    layout: &ResolvedLayout,
) -> Result<(ImageSize, Option<Warning>), Failure> {
    let Some((partition, file)) = argument.split_once('=') else {
        return Err(Failure::Input(format!(
            "bad --image argument \"{argument}\": expected PARTITION=FILE"
        )));
    };
    if partition.is_empty() || file.is_empty() {
        return Err(Failure::Input(format!(
            "bad --image argument \"{argument}\": expected PARTITION=FILE"
        )));
    }
    let metadata = fs::metadata(file)
        .map_err(|error| Failure::Input(format!("cannot read image {file}: {error}")))?;
    if !metadata.is_file() {
        return Err(Failure::Input(format!(
            "cannot read image {file}: not a regular file"
        )));
    }
    let unreadable =
        |error: std::io::Error| Failure::Input(format!("cannot read image {file}: {error}"));
    // The start of the file tells whether it is an ELF file; only then is the whole file read.
    let mut prefix = Vec::new();
    fs::File::open(file)
        .and_then(|opened| opened.take(4).read_to_end(&mut prefix))
        .map_err(unreadable)?;
    let mut warning = None;
    let size = if is_elf_image(file, &prefix) {
        let content = fs::read(file).map_err(unreadable)?;
        // The window of a flat image: the flash of the layout. The data, EEPROM, fuse and lock
        // spaces of an AVR file are not part of it, as when the image is flashed.
        let base_address = layout.flash.base_address;
        let window = ElfWindow {
            start: base_address,
            end: base_address.saturating_add(layout.flash.size),
            maximum_span: layout.flash.size,
            skip_from: is_avr_elf(&content).then_some(0x80_0000),
        };
        let image = decode_elf(&content, &window).map_err(|error| {
            Failure::Input(match error {
                ElfError::Invalid { message } => Error::Elf {
                    path: file.to_string(),
                    message,
                }
                .to_string(),
                // `OutOfMemory`, and an error that this match does not know yet.
                _ => format!("cannot read image {file}: {error}"),
            })
        })?;
        // An unknown partition is reported with the others by the layout's report.
        let target = layout
            .partitions
            .iter()
            .find(|found| found.definition.name == partition);
        if let Some(target) = target {
            let expected = base_address.saturating_add(target.offset);
            if image.start != expected {
                return Err(Failure::Error(Error::MisplacedElf {
                    path: file.to_string(),
                    start: image.start,
                    expected,
                    base_address,
                    partition: Some(partition.to_string()),
                }));
            }
        }
        if !image.skipped.is_empty() {
            warning = Some(Warning::ElfSegmentsNotWritten {
                path: file.to_string(),
                segments: image.skipped,
            });
        }
        u64::try_from(image.bytes.len()).unwrap_or(u64::MAX)
    } else if is_intel_hex(file) {
        let content = fs::read(file).map_err(unreadable)?;
        let image = decode_intel_hex(&content, layout.flash.size).map_err(|error| {
            Failure::Input(match error {
                IntelHexError::Invalid { line, message } => Error::IntelHex {
                    path: file.to_string(),
                    line,
                    message,
                }
                .to_string(),
                // `OutOfMemory`, and an error that this match does not know yet.
                _ => format!("cannot read image {file}: {error}"),
            })
        })?;
        // An unknown partition is reported with the others by the layout's report.
        let target = layout
            .partitions
            .iter()
            .find(|found| found.definition.name == partition);
        if let Some(target) = target {
            let base_address = layout.flash.base_address;
            let expected = base_address.saturating_add(target.offset);
            if image.start != expected {
                return Err(Failure::Error(Error::MisplacedIntelHex {
                    path: file.to_string(),
                    start: image.start,
                    expected,
                    base_address,
                    partition: Some(partition.to_string()),
                }));
            }
        }
        u64::try_from(image.bytes.len()).unwrap_or(u64::MAX)
    } else {
        metadata.len()
    };
    Ok((
        ImageSize {
            partition: partition.to_string(),
            size,
        },
        warning,
    ))
}

/// The manifest to check images against, and the board to use.
pub struct ManifestChoice<'a> {
    /// The manifest file.
    pub manifest: &'a Path,
    /// The board, when the manifest has several.
    pub board_identifier: Option<&'a str>,
}

/// The board of `manifest` that uses the layout file at `layout`.
fn board_for_layout<'m>(
    manifest: &'m Manifest,
    directory: &Path,
    layout: &Path,
    identifier: Option<&str>,
) -> Result<&'m Board, Failure> {
    let identifiers = || {
        manifest
            .boards
            .iter()
            .map(|board| board.identifier.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    if let Some(identifier) = identifier {
        return manifest
            .boards
            .iter()
            .find(|board| board.identifier == identifier)
            .ok_or_else(|| {
                Failure::Input(format!(
                    "the manifest has no board \"{identifier}\": the boards are {}",
                    identifiers()
                ))
            });
    }
    let wanted = fs::canonicalize(layout).ok();
    let uses_layout = |board: &&Board| {
        let Some(path) = &board.layout else {
            return false;
        };
        wanted.is_some() && fs::canonicalize(directory.join(path)).ok() == wanted
    };
    let mut found = manifest.boards.iter().filter(uses_layout);
    match (found.next(), found.next()) {
        (Some(board), None) => Ok(board),
        (None, _) => Err(Failure::Input(format!(
            "no board of the manifest uses the layout {}: the boards are {}; pass --board-identifier",
            layout.display(),
            identifiers()
        ))),
        (Some(_), Some(_)) => {
            let boards = manifest
                .boards
                .iter()
                .filter(uses_layout)
                .map(|board| board.identifier.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            Err(Failure::Input(format!(
                "several boards of the manifest use the layout {} ({boards}): pass --board-identifier",
                layout.display()
            )))
        }
    }
}

/// The sizes of the images a manifest board writes, and the warnings of preparing them.
fn manifest_sizes(
    layout: &Path,
    choice: &ManifestChoice<'_>,
) -> Result<(Vec<ImageSize>, Vec<Warning>), Failure> {
    let (manifest, mut source) = source::load_manifest(choice.manifest)?;
    let board = board_for_layout(
        &manifest,
        &source.directory,
        layout,
        choice.board_identifier,
    )?;
    let prepared =
        pollster::block_on(prepare(board, &mut source, &mut ())).map_err(Failure::Error)?;
    let sizes = prepared
        .images
        .iter()
        .filter_map(|image| {
            Some(ImageSize {
                partition: image.partition.clone()?,
                size: u64::try_from(image.bytes.len()).unwrap_or(u64::MAX),
            })
        })
        .collect();
    Ok((sizes, prepared.warnings))
}

/// The arguments of `layout check`.
pub struct CheckArguments<'a> {
    /// The layout file; without it, the layout of the board.
    pub layout: Option<&'a Path>,
    /// The images, as `PARTITION=FILE`.
    pub images: &'a [String],
    /// The board manifest.
    pub manifest: Option<&'a Path>,
    /// The board of the manifest.
    pub board_identifier: Option<&'a str>,
    /// The flash size to resolve a "detect" layout for.
    pub flash_size: Option<&'a str>,
    /// Whether to print JSON.
    pub json: bool,
}

/// `nanoflash layout check`. With a layout file, that layout is checked, and the images of
/// `--manifest` if it is given. Without one, the layout is that of the board of `--manifest`, else
/// of the Cargo package; the images are then the `--image` arguments if there are any, else those
/// of the board manifest.
pub fn check_command(arguments: &CheckArguments<'_>) -> Result<String, Failure> {
    if let Some(layout) = arguments.layout {
        if arguments.manifest.is_none() && arguments.board_identifier.is_some() {
            return Err(Failure::Input(
                "--board-identifier needs --manifest when a layout file is given".to_string(),
            ));
        }
        let choice = arguments.manifest.map(|manifest| ManifestChoice {
            manifest,
            board_identifier: arguments.board_identifier,
        });
        return check(
            layout,
            arguments.images,
            choice,
            arguments.json,
            arguments.flash_size,
        );
    }
    let board = board::choose("--manifest", arguments.manifest, arguments.board_identifier)?;
    let layout = board_layout(&board)?;
    let choice = arguments.images.is_empty().then(|| ManifestChoice {
        manifest: &board.manifest,
        board_identifier: board.board_identifier.as_deref(),
    });
    check(
        &layout,
        arguments.images,
        choice,
        arguments.json,
        arguments.flash_size,
    )
}

/// The layout file of the board that `board` names, as a path from the working directory.
fn board_layout(board: &BoardChoice) -> Result<PathBuf, Failure> {
    let (manifest, source) = source::load_manifest(&board.manifest)?;
    let layout = nanoflash::cargo::layout_of(&manifest, board.board_identifier.as_deref())
        .map_err(|message| Failure::Input(format!("{}: {message}", board.manifest.display())))?;
    Ok(source.directory.join(layout))
}

pub fn check(
    layout: &Path,
    images: &[String],
    manifest: Option<ManifestChoice<'_>>,
    json: bool,
    flash_size: Option<&str>,
) -> Result<String, Failure> {
    // Images are always checked against the layout on its minimum flash, the sizes `flash`
    // enforces; `--flash-size` only changes the offsets, sizes and headroom that are shown.
    let resolved = load(layout, None)?;
    let mut warnings = None;
    let sizes = match &manifest {
        Some(choice) => {
            let (sizes, found) = manifest_sizes(layout, choice)?;
            warnings = Some(found);
            sizes
        }
        None => {
            let mut sizes = Vec::new();
            let mut found = Vec::new();
            for argument in images {
                let (size, warning) = image_size(argument, &resolved)?;
                sizes.push(size);
                found.extend(warning);
            }
            // Without a manifest, the document has a warning list only when there is a warning.
            if !found.is_empty() {
                warnings = Some(found);
            }
            sizes
        }
    };
    let mut report = resolved
        .report(&sizes)
        .map_err(|LayoutErrors(errors)| Failure::Layout(errors))?;
    if flash_size.is_some() {
        report = load(layout, flash_size)?
            .report(&sizes)
            .map_err(|LayoutErrors(errors)| Failure::Layout(errors))?;
    }
    if !json {
        output::print_warnings(warnings.as_deref().unwrap_or(&[]), None);
    }
    Ok(if json {
        output::report_json(&report, warnings.as_deref())
    } else {
        output::report_table(&report)
    })
}

pub fn write(
    layout: &Path,
    format: Format,
    destination: &Path,
    json: bool,
    flash_size: Option<&str>,
) -> Result<String, Failure> {
    let resolved = load(layout, flash_size)?;
    let bytes: Vec<u8> = match format {
        Format::Espressif => espressif::write(&resolved),
        Format::Mbr => mbr::write(&resolved).map(|table| table.to_vec()),
        Format::Linker => linker::memory_regions(&resolved).map(String::into_bytes),
        Format::Constants => linker::rust_constants(&resolved).map(String::into_bytes),
    }
    .map_err(|error: TableError| Failure::Table(error))?;
    fs::write(destination, &bytes).map_err(|error| {
        Failure::Input(format!("cannot write {}: {error}", destination.display()))
    })?;
    let file = destination.display().to_string();
    Ok(if json {
        output::written_json(&file, bytes.len())
    } else {
        let kind = match format {
            Format::Espressif | Format::Mbr => "table",
            Format::Linker | Format::Constants => "output",
        };
        format!(
            "wrote {} {kind} to {file} ({} bytes)\n",
            format.name(),
            bytes.len()
        )
    })
}
