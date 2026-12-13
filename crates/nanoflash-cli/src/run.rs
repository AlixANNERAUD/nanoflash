//! `nanoflash run`: the Cargo runner. It flashes an application, then shows its serial output.
//!
//! Cargo calls a runner with the executable it built, so `nanoflash run` takes the application
//! image as an argument and writes it in place of the application image of the board. The board
//! comes from a manifest. The monitor then opens the application device without a second reset:
//! `flash` already reset the board into the application.

use crate::device::{
    self, Connection, MonitorOperation, flash_options, flash_output, flash_text,
    flash_with_progress, progress_format,
};
use crate::monitor::console::TerminalConsole;
use crate::monitor::defmt::DefmtDecoder;
use crate::monitor::end::{EndArguments, EndConditions};
use crate::monitor::lines::{Record, json_line};
use crate::monitor::ports::{MonitorPorts, MonitorTarget};
use crate::monitor::{self, Console, MonitorOptions};
use crate::output::{self, Failure};
use crate::source::{self, FileSource};
use crate::{ProgressFormat, layout};
use nanoflash::flash::FlashOptions;
use nanoflash::layout::Role;
use nanoflash::manifest::{Board, Image, ImageTarget, Manifest};
use nanoflash::transport::{SerialPort, UsbIdentity};
use std::path::Path;
use std::time::SystemTime;

/// The arguments of `nanoflash run`.
pub struct RunArguments<'a> {
    /// The application image: the ELF file of Cargo, or a binary or Intel HEX image.
    pub image: &'a Path,
    /// The board manifest.
    pub board: &'a Path,
    /// The board of the manifest, when it has several.
    pub board_identifier: Option<&'a str>,
    /// The serial port, else the only one that suits the board.
    pub port: Option<&'a str>,
    /// Erase the whole flash before writing.
    pub erase_all: bool,
    /// Do not check what was written.
    pub no_verify: bool,
    /// The baud rate of the serial output.
    pub baud_rate: u32,
    /// The baud rate of flashing.
    pub flash_baud_rate: Option<u32>,
    /// Only flash.
    pub no_monitor: bool,
    /// Send each key as it is typed.
    pub raw: bool,
    /// Print JSON.
    pub json: bool,
    /// How to report progress on standard error.
    pub progress: Option<ProgressFormat>,
    /// A transcript to replay instead of using a port.
    pub replay: Option<&'a Path>,
    /// The end conditions, as the user wrote them.
    pub end: EndArguments<'a>,
}

fn input(message: String) -> Failure {
    Failure::Input(message)
}

/// The text of `path`, made absolute: a runner starts in a directory that the manifest does not
/// know.
fn absolute_text(path: &Path) -> Result<String, Failure> {
    let absolute = std::path::absolute(path)
        .map_err(|error| input(format!("cannot resolve {}: {error}", path.display())))?;
    absolute
        .to_str()
        .map(String::from)
        .ok_or_else(|| input(format!("the path {} is not UTF-8 text", absolute.display())))
}

/// The position in `manifest.boards` of the board `image` is for.
fn chosen_board(manifest: &Manifest, board_identifier: Option<&str>) -> Result<usize, Failure> {
    if let Some(identifier) = board_identifier {
        return manifest
            .boards
            .iter()
            .position(|board| board.identifier == identifier)
            .ok_or_else(|| {
                input(format!(
                    "the manifest has no board \"{identifier}\": check --board-identifier"
                ))
            });
    }
    match manifest.boards.as_slice() {
        [_] => Ok(0),
        boards => {
            let names: Vec<String> = boards
                .iter()
                .map(|board| format!("\"{}\"", board.identifier))
                .collect();
            Err(input(format!(
                "the manifest lists several boards ({}): pass --board-identifier to say which one the image is for",
                names.join(", ")
            )))
        }
    }
}

/// Where the application image of `board` goes: the single `firmware` partition of its layout,
/// as its name and its offset.
fn firmware_partition(
    board: &Board,
    directory: &Path,
    file: &str,
) -> Result<(String, u64), Failure> {
    let resolved = layout::load(&directory.join(file), None)?;
    let firmware: Vec<(&str, u64)> = resolved
        .partitions
        .iter()
        .filter(|partition| partition.definition.role == Role::Firmware)
        .map(|partition| (partition.definition.name.as_str(), partition.offset))
        .collect();
    match firmware.as_slice() {
        [(name, offset)] => Ok(((*name).to_string(), *offset)),
        [] => Err(input(format!(
            "the layout of the board \"{}\" has no \"firmware\" partition, so nanoflash run does not know where the image goes: add one, or list the image in the manifest and use nanoflash flash",
            board.identifier
        ))),
        several => {
            let list: Vec<String> = several
                .iter()
                .map(|(name, offset)| format!("\"{name}\" at {offset:#x}"))
                .collect();
            Err(input(format!(
                "the layout of the board \"{}\" has several \"firmware\" partitions ({}): nanoflash run writes one image; list the images in the manifest and use nanoflash flash",
                board.identifier,
                list.join(", ")
            )))
        }
    }
}

/// The image as an error message names it: its path and its target.
fn describe_image(image: &Image) -> String {
    match &image.target {
        ImageTarget::Partition(name) => {
            format!("\"{}\" for the partition \"{name}\"", image.path)
        }
        ImageTarget::Offset(offset) => format!("\"{}\" for the offset {offset:#x}", image.path),
        // A kind of target that this version of the command does not know.
        _ => format!("\"{}\"", image.path),
    }
}

/// Replaces the application image of the board of `manifest` with `image`.
///
/// The manifest keeps only the board that `board_identifier` names, or its only board. With a
/// layout, the application image is the one that targets the single `firmware` partition, by its
/// name or by its offset; the manifest is refused when it has several, because `flash` refuses
/// them too. The image is added when the manifest has none, and the new image targets the
/// partition by name. Without a layout, the application image is the only image of
/// the board and it keeps its target. The new image is the absolute path of `image` and has no
/// digest. `manifest_directory` is the directory that the layout path is relative to.
pub fn with_application(
    manifest: &mut Manifest,
    board_identifier: Option<&str>,
    manifest_directory: &Path,
    image: &Path,
) -> Result<(), Failure> {
    let path = absolute_text(image)?;
    let index = chosen_board(manifest, board_identifier)?;
    let Some(mut board) = manifest.boards.drain(..).nth(index) else {
        return Err(input("the manifest has no such board".to_string()));
    };
    match board.layout.clone() {
        Some(file) => {
            let (name, offset) = firmware_partition(&board, manifest_directory, &file)?;
            let replaced = |image: &Image| match &image.target {
                ImageTarget::Partition(partition) => *partition == name,
                ImageTarget::Offset(at) => *at == offset,
                // A kind of target that this version of the command does not know.
                _ => false,
            };
            let application = Image {
                target: ImageTarget::Partition(name.clone()),
                path,
                sha256: None,
            };
            let matching: Vec<String> = board
                .images
                .iter()
                .filter(|image| replaced(image))
                .map(describe_image)
                .collect();
            match matching.len() {
                0 => board.images.push(application),
                1 => {
                    if let Some(old) = board.images.iter_mut().find(|image| replaced(image)) {
                        *old = application;
                    }
                }
                _ => {
                    // `flash` refuses such a manifest too: the images overlap.
                    return Err(input(format!(
                        "the board \"{}\" lists several images for the \"firmware\" partition \"{name}\" at {offset:#x} ({}): nanoflash run replaces one image; remove the others",
                        board.identifier,
                        matching.join(", ")
                    )));
                }
            }
        }
        None => match board.images.as_mut_slice() {
            [only] => {
                only.path = path;
                only.sha256 = None;
            }
            [] => {
                return Err(input(format!(
                    "the board \"{}\" has no layout and no image, so nanoflash run does not know where the image goes: give the board a layout with a \"firmware\" partition, or an image by offset",
                    board.identifier
                )));
            }
            images => {
                return Err(input(format!(
                    "the board \"{}\" has no layout and lists {} images, so nanoflash run does not know which one the image replaces: give the board a layout with a \"firmware\" partition",
                    board.identifier,
                    images.len()
                )));
            }
        },
    }
    manifest.boards.push(board);
    Ok(())
}

/// The port the monitor follows once the board is flashed: the application devices of `board`,
/// else the exact identity of the port that was open, else its path.
fn application_target(
    board: Option<&Board>,
    identity: Option<&UsbIdentity>,
    path: Option<&str>,
) -> MonitorTarget {
    let application_devices = board.map_or(&[][..], |board| &board.application_devices[..]);
    // The path is reached only when the port has no USB identity. Such a port does not leave and
    // come back under another name, so its path is the right target.
    device::monitor_target(application_devices, identity, path)
}

/// Flashes, then watches the serial output of the board.
struct RunOperation {
    /// The manifest, with the one board that is flashed.
    manifest: Manifest,
    source: FileSource,
    flash: FlashOptions,
    baud_rate: u32,
    no_monitor: bool,
    raw: bool,
    json: bool,
    progress: ProgressFormat,
    /// Decodes the defmt frames of the output, when the image is the ELF file of a firmware that
    /// uses defmt.
    defmt: Option<DefmtDecoder>,
    /// Why the image has no decoder, when it is an ELF file with a defmt table that nanoflash
    /// cannot use.
    defmt_note: Option<String>,
    /// The texts and the time limit that end the run.
    end: EndConditions,
}

/// The ELF magic number.
const ELF_MAGIC: &[u8] = b"\x7fELF";

/// The decoder of the defmt frames of `image`, when it is an ELF file with a defmt table. The
/// second value is a note for the user when the table cannot be used: the firmware is flashed
/// all the same, as the user did not ask for decoding.
fn image_decoder(image: &Path) -> (Option<DefmtDecoder>, Option<String>) {
    // A file that cannot be read is reported by the flash.
    let Ok(bytes) = std::fs::read(image) else {
        return (None, None);
    };
    if !bytes.starts_with(ELF_MAGIC) {
        return (None, None);
    }
    match DefmtDecoder::new(&bytes) {
        Ok(decoder) => (decoder, None),
        Err(error) => (
            None,
            Some(format!(
                "the defmt frames of {} are not decoded: {error}",
                image.display()
            )),
        ),
    }
}

impl MonitorOperation for RunOperation {
    type Output = String;

    async fn run<P: MonitorPorts>(
        mut self,
        port: P::Port,
        path: Option<String>,
        provider: &mut P,
    ) -> Result<String, Failure> {
        // The identity is read now: flashing takes the port, and the bootloader of a SAM-BA or
        // Caterina board has another identity than the application.
        let identity = port.identity();
        let report = flash_with_progress(
            &self.manifest,
            port,
            provider,
            &mut self.source,
            &self.flash,
            self.progress,
        )
        .await
        .map_err(Failure::Error)?;
        if self.no_monitor {
            return Ok(flash_output(&report, self.json));
        }
        let board = self.manifest.boards.first();
        let signals = device::monitor_signals(board, identity.as_ref());
        let target = application_target(board, identity.as_ref(), path.as_deref());
        if !self.json {
            output::print_warnings(&report.warnings);
        }
        // The terminal changes only now: the progress of flashing is written on a normal one.
        let mut console = TerminalConsole::new(self.raw)?;
        let shown = if self.json {
            json_line(SystemTime::now(), &Record::Flashed(&report))
        } else {
            flash_text(&report)
        };
        console
            .output(shown.as_bytes())
            .map_err(|error| Failure::Error(monitor::output_error(error)))?;
        if let Some(note) = &self.defmt_note {
            console.note(note);
        }
        if !self.json {
            console.note(&format!(
                "monitoring {target} at {} baud; Ctrl-C quits",
                self.baud_rate
            ));
        }
        let options = MonitorOptions {
            baud_rate: self.baud_rate,
            json: self.json,
            raw: self.raw,
            signals,
            reconnect_timeout: monitor::RECONNECT_TIMEOUT,
            end: self.end,
        };
        monitor::monitor(provider, None, &target, &options, &mut console, self.defmt)
            .await
            .map_err(Failure::Error)?
            .check()?;
        Ok(String::new())
    }
}

/// `nanoflash run`: flashes the application, then shows what it writes to its serial port, until
/// the user quits or an end condition ends the run.
pub fn run_command(arguments: &RunArguments<'_>) -> Result<String, Failure> {
    // Everything that can be refused is refused before the device is touched.
    let end = EndConditions::from_arguments(arguments.end)?;
    let (mut manifest, source) = source::load_manifest(arguments.board)?;
    with_application(
        &mut manifest,
        arguments.board_identifier,
        &source.directory,
        arguments.image,
    )?;
    crate::volume::refuse_for_uf2(&manifest, arguments.board_identifier, "run")?;
    crate::usb::refuse_for_dfu(&manifest, arguments.board_identifier, "run")?;
    if !arguments.no_monitor {
        device::refuse_touch_rate(&manifest.boards, arguments.baud_rate)?;
    }
    let (defmt, defmt_note) = if arguments.no_monitor {
        (None, None)
    } else {
        image_decoder(arguments.image)
    };
    let connection = Connection {
        port: arguments.port,
        replay: arguments.replay,
        record: None,
        filters: device::board_filters(&manifest, None),
    };
    device::connect_monitor(
        &connection,
        RunOperation {
            flash: flash_options(
                arguments.board_identifier,
                arguments.erase_all,
                arguments.no_verify,
                arguments.flash_baud_rate,
            ),
            manifest,
            source,
            baud_rate: arguments.baud_rate,
            no_monitor: arguments.no_monitor,
            raw: arguments.raw,
            json: arguments.json,
            progress: progress_format(arguments.progress, arguments.json),
            defmt,
            defmt_note,
            end,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanoflash::manifest::{Image, ImageTarget};
    use nanoflash::transport::DeviceFilter;
    use std::fs;
    use std::path::PathBuf;

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../nanoflash/tests/boards")
    }

    /// A scratch directory under `target`, removed when dropped.
    fn scratch() -> tempfile::TempDir {
        let parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-scratch");
        fs::create_dir_all(&parent).expect("the scratch directory can be created");
        tempfile::tempdir_in(parent).expect("a scratch directory can be created")
    }

    fn nano_33_ble() -> Manifest {
        let text = fs::read_to_string(fixtures().join("nano33ble.toml")).unwrap();
        Manifest::parse(&text).unwrap()
    }

    fn defmt_image() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/images/defmt.elf")
    }

    #[test]
    fn an_elf_image_with_a_defmt_table_has_a_decoder() {
        let (decoder, note) = image_decoder(&defmt_image());
        assert!(decoder.is_some());
        assert_eq!(note, None);
    }

    #[test]
    fn an_image_without_a_defmt_table_has_no_decoder_and_no_note() {
        let elf = fixtures().join("../images/application.elf");
        let binary = fixtures().join("../images/application.bin");
        for image in [elf.as_path(), binary.as_path(), Path::new("missing.elf")] {
            let (decoder, note) = image_decoder(image);
            assert!(decoder.is_none(), "{}", image.display());
            assert_eq!(note, None, "{}", image.display());
        }
    }

    #[test]
    fn a_defmt_table_that_cannot_be_used_is_a_note() {
        let directory = scratch();
        let mut bytes = fs::read(defmt_image()).unwrap();
        // The table is the symbols of the file: a file cut in the middle has none that works.
        bytes.truncate(bytes.len() / 2);
        let path = directory.path().join("cut.elf");
        fs::write(&path, bytes).unwrap();
        let (decoder, note) = image_decoder(&path);
        assert!(decoder.is_none());
        let note = note.unwrap();
        assert!(
            note.contains("cut.elf") && note.contains("not decoded"),
            "{note}"
        );
    }

    fn message(result: Result<(), Failure>) -> String {
        match result {
            Err(Failure::Input(message)) => message,
            other => panic!("expected an input failure, got {other:?}"),
        }
    }

    fn application(path: &Path) -> Image {
        Image {
            target: ImageTarget::Partition("application".to_string()),
            path: path.to_str().expect("the path is UTF-8 text").to_string(),
            sha256: None,
        }
    }

    fn partition(name: &str, path: &str) -> Image {
        Image {
            target: ImageTarget::Partition(name.to_string()),
            path: path.to_string(),
            sha256: Some([7; 32]),
        }
    }

    #[test]
    fn replaces_the_firmware_image() {
        let mut manifest = nano_33_ble();
        let board = &mut manifest.boards[0];
        board.images.insert(0, partition("bootloader", "boot.bin"));
        board.images.push(partition("storage", "storage.bin"));
        let before = board.images.clone();
        let elf = Path::new("firmware/application.elf");
        with_application(&mut manifest, None, &fixtures(), elf).unwrap();
        let absolute = std::path::absolute(elf).unwrap();
        let images = &manifest.boards[0].images;
        assert_eq!(images.len(), 3);
        assert_eq!(images[0], before[0]);
        assert_eq!(images[1], application(&absolute));
        assert_eq!(images[2], before[2]);
        assert!(images[1].path.starts_with('/'), "{}", images[1].path);
    }

    #[test]
    fn adds_the_firmware_image() {
        let mut manifest = nano_33_ble();
        manifest.boards[0].images.clear();
        let elf = Path::new("firmware/application.elf");
        with_application(&mut manifest, None, &fixtures(), elf).unwrap();
        let absolute = std::path::absolute(elf).unwrap();
        assert_eq!(manifest.boards[0].images, [application(&absolute)]);
    }

    #[test]
    fn image_by_offset_is_replaced() {
        let mut manifest = nano_33_ble();
        let board = &mut manifest.boards[0];
        board.images = vec![
            partition("bootloader", "boot.bin"),
            Image {
                target: ImageTarget::Offset(0x10000),
                path: "old.bin".to_string(),
                sha256: Some([1; 32]),
            },
        ];
        let elf = Path::new("firmware/application.elf");
        with_application(&mut manifest, None, &fixtures(), elf).unwrap();
        let absolute = std::path::absolute(elf).unwrap();
        let images = &manifest.boards[0].images;
        assert_eq!(images.len(), 2);
        assert_eq!(images[0].path, "boot.bin");
        assert_eq!(images[1], application(&absolute));
    }

    #[test]
    fn a_second_image_of_the_partition_is_refused() {
        let elf = Path::new("firmware/application.elf");

        // One image by name and one by offset: both are for the partition at 0x10000.
        let mut manifest = nano_33_ble();
        let board = &mut manifest.boards[0];
        board.images.push(partition("storage", "storage.bin"));
        board.images.push(Image {
            target: ImageTarget::Offset(0x10000),
            path: "duplicate.bin".to_string(),
            sha256: None,
        });
        let failure = with_application(&mut manifest, None, &fixtures(), elf);
        assert_eq!(
            message(failure),
            "the board \"arduino-nano-33-ble\" lists several images for the \"firmware\" partition \"application\" at 0x10000 (\"../images/application.bin\" for the partition \"application\", \"duplicate.bin\" for the offset 0x10000): nanoflash run replaces one image; remove the others"
        );

        // Two images by name.
        let mut manifest = nano_33_ble();
        manifest.boards[0]
            .images
            .push(partition("application", "again.bin"));
        let failure = with_application(&mut manifest, None, &fixtures(), elf);
        assert_eq!(
            message(failure),
            "the board \"arduino-nano-33-ble\" lists several images for the \"firmware\" partition \"application\" at 0x10000 (\"../images/application.bin\" for the partition \"application\", \"again.bin\" for the partition \"application\"): nanoflash run replaces one image; remove the others"
        );
    }

    fn without_layout(images: &[u64]) -> Manifest {
        let mut text = String::from(
            "[[board]]\nidentifier = \"web\"\nprotocol = \"espressif\"\nchip = \"esp32\"\n",
        );
        for offset in images {
            text.push_str(&format!(
                "\n[[board.image]]\noffset = {offset}\npath = \"image-{offset}.bin\"\n"
            ));
        }
        Manifest::parse(&text).unwrap()
    }

    #[test]
    fn a_port_without_identity_is_followed_by_its_path() {
        // A board without application devices, on a port that is not USB: the path is the only
        // way to find the port again. The target never is an empty list of devices.
        let manifest = without_layout(&[0]);
        let board = manifest.boards.first();
        assert_eq!(
            application_target(board, None, Some("/dev/ttyAMA0")),
            MonitorTarget::Path("/dev/ttyAMA0".to_string())
        );
        // A replayed port has no path: any port that opens again is the one.
        assert_eq!(
            application_target(board, None, None),
            MonitorTarget::Path("replay".to_string())
        );
        // The identity comes before the path.
        let identity = UsbIdentity {
            vendor: 0x303a,
            product: 0x1001,
            serial_number: None,
        };
        assert_eq!(
            application_target(board, Some(&identity), Some("/dev/ttyACM0")),
            MonitorTarget::Devices(vec![DeviceFilter::exact(&identity)])
        );
    }

    #[test]
    fn without_layout_the_only_image() {
        let mut manifest = without_layout(&[0x10000]);
        let elf = Path::new("firmware/application.elf");
        with_application(&mut manifest, None, Path::new("."), elf).unwrap();
        let absolute = std::path::absolute(elf).unwrap();
        assert_eq!(
            manifest.boards[0].images,
            [Image {
                target: ImageTarget::Offset(0x10000),
                path: absolute.to_str().unwrap().to_string(),
                sha256: None,
            }]
        );

        let mut manifest = without_layout(&[0, 0x10000]);
        let failure = with_application(&mut manifest, None, Path::new("."), elf);
        assert_eq!(
            message(failure),
            "the board \"web\" has no layout and lists 2 images, so nanoflash run does not know which one the image replaces: give the board a layout with a \"firmware\" partition"
        );
    }

    #[test]
    fn without_layout_and_without_image_nothing_says_where_to_write() {
        let mut manifest = without_layout(&[]);
        let elf = Path::new("firmware/application.elf");
        let failure = with_application(&mut manifest, None, Path::new("."), elf);
        assert_eq!(
            message(failure),
            "the board \"web\" has no layout and no image, so nanoflash run does not know where the image goes: give the board a layout with a \"firmware\" partition, or an image by offset"
        );
    }

    /// A manifest whose board uses the layout `layout`, written next to it.
    fn with_layout(directory: &Path, layout: &str) -> Manifest {
        fs::write(directory.join("layout.toml"), layout).unwrap();
        Manifest::parse(
            "[[board]]\nidentifier = \"b\"\nprotocol = \"samba\"\nchip = \"c\"\nlayout = \"layout.toml\"\n",
        )
        .unwrap()
    }

    #[test]
    fn firmware_partitions_must_be_one() {
        let directory = scratch();
        let elf = Path::new("application.elf");

        let mut manifest = with_layout(
            directory.path(),
            "[flash]\nsize = \"1 MiB\"\n\n\
             [[partition]]\nname = \"boot\"\nrole = \"bootloader\"\noffset = 0\nsize = \"64 KiB\"\n",
        );
        let failure = with_application(&mut manifest, None, directory.path(), elf);
        assert_eq!(
            message(failure),
            "the layout of the board \"b\" has no \"firmware\" partition, so nanoflash run does not know where the image goes: add one, or list the image in the manifest and use nanoflash flash"
        );

        let mut manifest = with_layout(
            directory.path(),
            "[flash]\nsize = \"2 MiB\"\n\n\
             [[partition]]\nname = \"a\"\nrole = \"firmware\"\noffset = 0x10000\nsize = \"1 MiB\"\n\n\
             [[partition]]\nname = \"b\"\nrole = \"firmware\"\noffset = 0x110000\nsize = \"512 KiB\"\n",
        );
        let failure = with_application(&mut manifest, None, directory.path(), elf);
        assert_eq!(
            message(failure),
            "the layout of the board \"b\" has several \"firmware\" partitions (\"a\" at 0x10000, \"b\" at 0x110000): nanoflash run writes one image; list the images in the manifest and use nanoflash flash"
        );
    }

    fn two_boards() -> Manifest {
        Manifest::parse(
            "[[board]]\nidentifier = \"a\"\nprotocol = \"samba\"\nchip = \"c\"\n\n\
             [[board.image]]\noffset = 0\npath = \"a.bin\"\n\n\
             [[board]]\nidentifier = \"b\"\nprotocol = \"samba\"\nchip = \"c\"\n\n\
             [[board.image]]\noffset = 0\npath = \"b.bin\"\n",
        )
        .unwrap()
    }

    #[test]
    fn several_boards_need_an_identifier() {
        let elf = Path::new("application.elf");
        let mut manifest = two_boards();
        let failure = with_application(&mut manifest, None, Path::new("."), elf);
        assert_eq!(
            message(failure),
            "the manifest lists several boards (\"a\", \"b\"): pass --board-identifier to say which one the image is for"
        );

        let mut manifest = two_boards();
        with_application(&mut manifest, Some("b"), Path::new("."), elf).unwrap();
        assert_eq!(manifest.boards.len(), 1);
        assert_eq!(manifest.boards[0].identifier, "b");
        assert!(
            manifest.boards[0].images[0]
                .path
                .ends_with("application.elf")
        );

        let mut manifest = two_boards();
        let failure = with_application(&mut manifest, Some("c"), Path::new("."), elf);
        assert_eq!(
            message(failure),
            "the manifest has no board \"c\": check --board-identifier"
        );
    }
}
