//! The `nanoflash` command.
//!
//! This library holds the code of the two binaries of the package, `nanoflash` and
//! `cargo-nanoflash`. The command is the interface: nothing in it is a stable Rust API.

#![doc(hidden)]
#![forbid(unsafe_code)]

mod board;
mod device;
mod espressif_image;
mod guard;
mod image;
mod layout;
mod monitor;
mod output;
mod read;
mod remote;
mod run;
mod source;
mod usb;
mod volume;

use getargs_derive::{Error as ArgumentError, GetArgs, Subcommand, ValueEnum};
use monitor::lines::{Record, json_line};
use output::{Failure, Mode};
use std::ffi::OsString;
use std::io::{self, ErrorKind, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::SystemTime;

/// Lay out flash and write firmware to microcontroller boards of any vendor.
#[derive(Debug, GetArgs)]
#[command(name = "nanoflash", version)]
struct Arguments {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Work with a layout file.
    Layout {
        #[command(subcommand)]
        command: LayoutCommand,
    },
    /// Write the images of a board to the device on a serial port.
    Flash {
        /// The board manifest (TOML or JSON); by default the board of the Cargo package.
        #[arg(long, value_name = "MANIFEST")]
        board: Option<PathBuf>,
        /// The serial port; by default the only one that suits the board. For a board with a UF2 bootloader it is the port to touch at 1200 baud when the board has the reset "uf2-touch-1200".
        #[arg(long, conflicts_with = "replay")]
        port: Option<String>,
        /// The directory where the system mounted the drive of a UF2 bootloader; by default the FAT drive that has INFO_UF2.TXT.
        #[arg(long, value_name = "DIRECTORY", conflicts_with = "replay")]
        volume: Option<PathBuf>,
        /// The USB device of a board with the protocol dfu, as VENDOR:PRODUCT or VENDOR:PRODUCT:SERIAL in hexadecimal; by default the only USB device that the board lists.
        #[arg(
            long,
            value_name = "DEVICE",
            conflicts_with = "port",
            conflicts_with = "volume",
            conflicts_with = "replay"
        )]
        usb_device: Option<String>,
        /// The board of the manifest to flash, when the device cannot tell; by default the one the Cargo package names.
        #[arg(long)]
        board_identifier: Option<String>,
        /// Erase the whole flash of the chip before writing; on SAM-BA, all of it after the bootloader; on AVR, the flash below the bootloader.
        #[arg(long)]
        erase_all: bool,
        /// Do not check what was written.
        #[arg(long)]
        no_verify: bool,
        /// The baud rate to flash at [default: 460800 through a UART bridge, 115200 on USB-Serial-JTAG; ignored on SAM-BA; the bootloader's rate on STK500v1 (default 115200, then 57600) and STK500v2 (115200), ignored on AVR109].
        #[arg(long)]
        baud_rate: Option<u32>,
        /// How to report progress on standard error; quiet with --json.
        #[arg(long, value_enum)]
        progress: Option<ProgressFormat>,
        /// Print one JSON document instead of sentences.
        #[arg(long)]
        json: bool,
        #[arg(long, hide)]
        record: Option<PathBuf>,
        #[arg(long, hide)]
        replay: Option<PathBuf>,
    },
    /// Read the flash of the device on a serial port into a file: a backup before flashing.
    Read {
        /// The board manifest (TOML or JSON); by default the board of the Cargo package.
        #[arg(long, value_name = "MANIFEST")]
        board: Option<PathBuf>,
        /// The serial port; by default the only one that suits the board.
        #[arg(long, conflicts_with = "replay")]
        port: Option<String>,
        /// The USB device of a board with the protocol dfu, as VENDOR:PRODUCT or VENDOR:PRODUCT:SERIAL in hexadecimal; by default the only USB device that the board lists.
        #[arg(
            long,
            value_name = "DEVICE",
            conflicts_with = "port",
            conflicts_with = "replay"
        )]
        usb_device: Option<String>,
        /// The board of the manifest to read, when the device cannot tell; by default the one the Cargo package names.
        #[arg(long)]
        board_identifier: Option<String>,
        /// Read this partition of the layout of the board, placed for the flash of the chip; by default the whole flash.
        #[arg(long, value_name = "NAME", conflicts_with = "address")]
        partition: Option<String>,
        /// The flash offset to start reading at, such as 0x7000; needs --size.
        #[arg(long, value_name = "OFFSET", requires = "size")]
        address: Option<String>,
        /// The number of bytes to read, such as 4096 or 32 KiB; needs --address.
        #[arg(long, value_name = "SIZE", requires = "address")]
        size: Option<String>,
        /// The file to write; it is written whole or not at all.
        #[arg(long, value_name = "FILE")]
        output: PathBuf,
        /// Replace the output file when it exists.
        #[arg(long)]
        force: bool,
        /// The baud rate to read at, as --baud-rate of flash.
        #[arg(long)]
        baud_rate: Option<u32>,
        /// Read an Espressif chip through its ROM loader, without loading the flasher stub into its RAM: slower. The other chips ignore it.
        #[arg(long)]
        no_stub: bool,
        /// How to report progress on standard error; quiet with --json.
        #[arg(long, value_enum)]
        progress: Option<ProgressFormat>,
        /// Print one JSON document instead of sentences.
        #[arg(long)]
        json: bool,
        #[arg(long, hide)]
        record: Option<PathBuf>,
        #[arg(long, hide)]
        replay: Option<PathBuf>,
    },
    /// Connect to a device and tell what chip it is.
    Detect {
        /// The serial port. Not needed with --replay, with --usb-device or with --protocol dfu.
        #[arg(long, conflicts_with = "replay", conflicts_with = "usb_device")]
        port: Option<String>,
        /// The USB device of the protocol dfu, as VENDOR:PRODUCT or VENDOR:PRODUCT:SERIAL in hexadecimal; by default the only device 0483:df11 (the system bootloader of an STM32).
        #[arg(
            long,
            value_name = "DEVICE",
            conflicts_with = "port",
            conflicts_with = "replay"
        )]
        usb_device: Option<String>,
        /// The protocol of the device, when its USB identity does not tell. With --replay, "dfu" tells that the transcript is a USB session.
        #[arg(long, value_enum)]
        protocol: Option<ProtocolArgument>,
        /// How to report progress on standard error; quiet with --json.
        #[arg(long, value_enum)]
        progress: Option<ProgressFormat>,
        /// Print one JSON document instead of sentences.
        #[arg(long)]
        json: bool,
        #[arg(long, hide)]
        record: Option<PathBuf>,
        #[arg(long, hide)]
        replay: Option<PathBuf>,
    },
    /// Show what a board writes to its serial port and send what you type.
    Monitor {
        /// The serial port; by default the only one that suits the board, else the only USB serial port.
        #[arg(long, conflicts_with = "replay")]
        port: Option<String>,
        /// The board manifest (TOML or JSON): its USB identities find the port; --reset uses its protocol and reset sequence. By default the board of the Cargo package, if it names one.
        #[arg(long, value_name = "MANIFEST")]
        board: Option<PathBuf>,
        /// The board of the manifest, when it has several; by default the one the Cargo package names.
        #[arg(long)]
        board_identifier: Option<String>,
        /// The baud rate of the serial output.
        #[arg(long, default_value_t = 115_200)]
        baud_rate: u32,
        /// Send each key as it is typed instead of a line at a time; Ctrl-C quits. When standard input is not a terminal, send its bytes unchanged.
        #[arg(long)]
        raw: bool,
        /// Reset the board into its application first, through its bootloader.
        #[arg(long)]
        reset: bool,
        /// Decode the defmt frames of this firmware's ELF file in the output.
        #[arg(long, value_name = "FILE")]
        elf: Option<PathBuf>,
        /// Print one JSON object per line of output, with its time.
        #[arg(long)]
        json: bool,
        /// How to report the progress of --reset on standard error; quiet with --json.
        #[arg(long, value_enum)]
        progress: Option<ProgressFormat>,
        /// End the run, and pass, when a line of output contains this text (a plain substring); exit code 5 if --timeout passes first.
        #[arg(long, value_name = "TEXT")]
        until: Option<String>,
        /// End the run, and fail with exit code 4, when a line contains this text (repeatable); checked before --until.
        #[arg(long, value_name = "TEXT")]
        fail_on: Vec<String>,
        /// The time limit, such as 30s, 2m or 1h: with --until the run fails with exit code 5, without it the run ends and passes if a device was open all the time.
        #[arg(long, value_name = "DURATION")]
        timeout: Option<String>,
        #[arg(long, hide)]
        replay: Option<PathBuf>,
    },
    /// Flash an application, then show what it writes to its serial port: a runner for Cargo.
    Run {
        /// The firmware to flash: the ELF file Cargo builds, or a binary or Intel HEX image.
        #[arg(
            required_unless_present = "list_targets",
            conflicts_with = "list_targets"
        )]
        image: Option<PathBuf>,
        /// The board manifest (TOML or JSON): the image replaces the one of its "firmware" partition. By default the board of the Cargo package.
        #[arg(long, value_name = "MANIFEST")]
        board: Option<PathBuf>,
        /// The board of the manifest, when it has several; by default the one the Cargo package names.
        #[arg(long)]
        board_identifier: Option<String>,
        /// The serial port; by default the only one that suits the board.
        #[arg(long, conflicts_with = "replay")]
        port: Option<String>,
        /// Erase the whole flash of the chip before writing; on SAM-BA, all of it after the bootloader; on AVR, the flash below the bootloader.
        #[arg(long)]
        erase_all: bool,
        /// Do not check what was written.
        #[arg(long)]
        no_verify: bool,
        /// The baud rate of the serial output.
        #[arg(long, default_value_t = 115_200)]
        baud_rate: u32,
        /// The baud rate to flash at, as --baud-rate of flash.
        #[arg(long)]
        flash_baud_rate: Option<u32>,
        /// Only flash: do not watch the serial output afterwards.
        #[arg(long)]
        no_monitor: bool,
        /// Send input as it comes, not by line: the keys of a terminal (Ctrl-C quits) or the bytes of a pipe, also with --remote.
        #[arg(long, conflicts_with = "no_monitor")]
        raw: bool,
        /// Print one JSON document with --no-monitor, else one JSON object per line, with its time.
        #[arg(long)]
        json: bool,
        /// How to report the progress of flashing on standard error; quiet with --json.
        #[arg(long, value_enum)]
        progress: Option<ProgressFormat>,
        /// End the run, and pass, when a line of output contains this text (a plain substring); exit code 5 if --timeout passes first.
        #[arg(long, value_name = "TEXT", conflicts_with = "no_monitor")]
        until: Option<String>,
        /// End the run, and fail with exit code 4, when a line contains this text (repeatable); checked before --until.
        #[arg(long, value_name = "TEXT", conflicts_with = "no_monitor")]
        fail_on: Vec<String>,
        /// The time limit of the monitor, from the end of flashing, such as 30s, 2m or 1h: with --until the run fails with exit code 5, without it the run ends and passes if a device was open all the time.
        #[arg(long, value_name = "DURATION", conflicts_with = "no_monitor")]
        timeout: Option<String>,
        #[arg(long, hide)]
        replay: Option<PathBuf>,
        /// Run the image on a board of the hardware test server at ADDRESS (http:// or https://) instead of on a local board. The token of the server is in the environment variable NANOFLASH_TOKEN.
        #[arg(
            long,
            value_name = "ADDRESS",
            conflicts_with = "board",
            conflicts_with = "board_identifier",
            conflicts_with = "port",
            conflicts_with = "erase_all",
            conflicts_with = "no_verify",
            conflicts_with = "flash_baud_rate",
            conflicts_with = "no_monitor",
            conflicts_with = "progress",
            conflicts_with = "replay"
        )]
        remote: Option<String>,
        /// The name of the target of the server that runs the image.
        #[arg(long, value_name = "NAME", requires = "remote")]
        target: Option<String>,
        /// Print the targets of the server and whether each is busy, then stop.
        #[arg(long, requires = "remote")]
        list_targets: bool,
        /// The longest total time to wait for a place when the queue of the server is full, such as 5m; by default the command does not wait.
        #[arg(long, value_name = "DURATION", requires = "remote")]
        queue_wait: Option<String>,
    },
    /// Work with flash images.
    Image {
        #[command(subcommand)]
        command: ImageCommand,
    },
}

#[derive(Debug, Subcommand)]
enum ImageCommand {
    /// Merge the images of a board into one flash image.
    Build {
        /// The board manifest (TOML or JSON); by default the board of the Cargo package.
        #[arg(long, value_name = "MANIFEST")]
        board: Option<PathBuf>,
        /// The board of the manifest, when it has several; by default the one the Cargo package names.
        #[arg(long)]
        board_identifier: Option<String>,
        /// The file to write.
        #[arg(long)]
        output: PathBuf,
        /// The format of the file: the flash image, or a UF2 file that a UF2 bootloader takes by file copy.
        #[arg(long, value_enum, default_value_t = ImageFormat::Binary)]
        format: ImageFormat,
        /// Pad the image to the flash size of the layout (the minimum of a "detect" layout, or --flash-size).
        #[arg(long)]
        fill: bool,
        /// Build for this flash size a layout whose flash size is "detect", such as "16 MiB"; by default for its minimum.
        #[arg(long, value_name = "SIZE")]
        flash_size: Option<String>,
        /// Print one JSON document instead of a sentence.
        #[arg(long)]
        json: bool,
    },
}

/// The formats of the file of `image build`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum ImageFormat {
    /// The flash image, from offset 0, `0xFF` between the images.
    Binary,
    /// A UF2 file: blocks at the addresses of the memory map, for the family of the chip.
    Uf2,
}

/// How progress is reported on standard error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum ProgressFormat {
    /// One line per stage.
    Human,
    /// One JSON object per event.
    Json,
    /// Nothing.
    Quiet,
}

/// The protocols `detect` can be told to speak.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum ProtocolArgument {
    /// The Espressif ROM loader.
    Espressif,
    /// Arduino's SAM-BA bootloaders (Nano 33 BLE, SAMD21 boards).
    Samba,
    /// STK500v1: Arduino Uno, Nano, Pro Mini (Optiboot, old bootloader); `arduino` in
    /// `boards.txt`.
    #[value(alias = "arduino")]
    Stk500v1,
    /// STK500v2: Arduino Mega 2560; `wiring` in `boards.txt`.
    #[value(alias = "wiring")]
    Stk500v2,
    /// AVR109: Arduino Leonardo, Micro, Pro Micro (Caterina).
    Avr109,
    /// USB DFU: the system bootloader of an STM32, found by its USB identity, not a serial port.
    Dfu,
}

#[derive(Debug, Subcommand)]
enum LayoutCommand {
    /// Check a layout and print the offset, size and headroom of every partition.
    Check {
        /// The layout file; by default the layout of the board of the Cargo package, or of --manifest.
        layout: Option<PathBuf>,
        /// An image written to a partition, as PARTITION=FILE (repeatable).
        #[arg(
            long = "image",
            value_name = "PARTITION=FILE",
            conflicts_with = "manifest"
        )]
        images: Vec<String>,
        /// A board manifest: check the images it writes instead.
        #[arg(long, value_name = "MANIFEST")]
        manifest: Option<PathBuf>,
        /// The board of the manifest, when several use the layout; by default the one the Cargo package names.
        #[arg(long)]
        board_identifier: Option<String>,
        /// Resolve a layout whose flash size is "detect" for this flash size, such as "16 MiB"; images are still checked against the minimum flash size, as `flash` does.
        #[arg(long, value_name = "SIZE")]
        flash_size: Option<String>,
        /// Print one JSON document instead of the table.
        #[arg(long)]
        json: bool,
    },
    /// Write a partition table, a linker script or constants for a layout.
    Write {
        /// The layout file.
        layout: PathBuf,
        /// What to write.
        #[arg(long, value_enum)]
        format: Format,
        /// The file to write.
        #[arg(long)]
        output: PathBuf,
        /// Resolve a layout whose flash size is "detect" for this flash size, such as "16 MiB".
        #[arg(long, value_name = "SIZE")]
        flash_size: Option<String>,
        /// Print one JSON document instead of a sentence.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Format {
    /// The Espressif partition table (binary).
    Espressif,
    /// The master boot record (binary).
    Mbr,
    /// Linker memory regions (text).
    Linker,
    /// Rust constants for a build script (text).
    Constants,
}

impl Format {
    fn name(self) -> &'static str {
        match self {
            Format::Espressif => "espressif",
            Format::Mbr => "mbr",
            Format::Linker => "linker",
            Format::Constants => "constants",
        }
    }
}

/// Run the `nanoflash` command with `arguments`, which do not include the program name.
/// Return the exit code.
pub fn main_with(arguments: Vec<OsString>) -> ExitCode {
    let arguments_parsed = match parse(&arguments) {
        Ok(parsed) => parsed,
        Err(error) => return argument_error(error, &arguments),
    };
    if let Command::Run {
        remote: Some(address),
        image,
        target,
        list_targets,
        until,
        fail_on,
        timeout,
        queue_wait,
        raw,
        json,
        ..
    } = &arguments_parsed.command
    {
        return remote::command(&remote::RemoteArguments {
            address,
            target: target.as_deref(),
            list_targets: *list_targets,
            image: image.as_deref(),
            end: monitor::end::EndArguments {
                until: until.as_deref(),
                fail_on,
                timeout: timeout.as_deref(),
            },
            queue_wait: queue_wait.as_deref(),
            raw: *raw,
            json: *json,
        });
    }
    let (mode, result) = run(arguments_parsed.command);
    match result {
        Ok(text) => emit(&mut io::stdout().lock(), &text, 0),
        // The monitor printed the result of the run: only the exit code is left.
        Err(failure) if failure.is_reported() => ExitCode::from(failure.code()),
        Err(failure) => match mode {
            Mode::Json => emit(&mut io::stdout().lock(), &failure.json(), failure.code()),
            Mode::JsonLines => {
                let line = json_line(SystemTime::now(), &Record::Error(&failure.objects()));
                emit(&mut io::stdout().lock(), &line, failure.code())
            }
            Mode::Human => emit(&mut io::stderr().lock(), &failure.human(), failure.code()),
        },
    }
}

/// Parse `arguments`, which do not include the program name. On Unix an argument can be any
/// bytes, as for a path; elsewhere it must be Unicode text.
#[cfg(unix)]
fn parse(arguments: &[OsString]) -> Result<Arguments, ArgumentError<'_>> {
    use std::os::unix::ffi::OsStrExt;
    Arguments::from_bytes(arguments.iter().map(|argument| argument.as_bytes()))
}

/// Parse `arguments`, which do not include the program name. On Unix an argument can be any
/// bytes, as for a path; elsewhere it must be Unicode text.
#[cfg(not(unix))]
fn parse(arguments: &[OsString]) -> Result<Arguments, ArgumentError<'_>> {
    let mut texts = Vec::with_capacity(arguments.len());
    for argument in arguments {
        match argument.to_str() {
            Some(text) => texts.push(text),
            None => {
                return Err(ArgumentError::InvalidUtf8 {
                    name: None,
                    value: argument.as_encoded_bytes(),
                });
            }
        }
    }
    Arguments::from_args(texts.into_iter())
}

/// Run a command: how it prints, and what it printed or why it failed.
fn run(command: Command) -> (Mode, Result<String, Failure>) {
    match command {
        Command::Layout { command } => match command {
            LayoutCommand::Check {
                layout,
                images,
                manifest,
                board_identifier,
                flash_size,
                json,
            } => (
                Mode::document(json),
                layout::check_command(&layout::CheckArguments {
                    layout: layout.as_deref(),
                    images: &images,
                    manifest: manifest.as_deref(),
                    board_identifier: board_identifier.as_deref(),
                    flash_size: flash_size.as_deref(),
                    json,
                }),
            ),
            LayoutCommand::Write {
                layout,
                format,
                output,
                flash_size,
                json,
            } => (
                Mode::document(json),
                layout::write(&layout, format, &output, json, flash_size.as_deref()),
            ),
        },
        Command::Flash {
            board,
            port,
            volume,
            usb_device,
            board_identifier,
            erase_all,
            no_verify,
            baud_rate,
            progress,
            json,
            record,
            replay,
        } => (
            Mode::document(json),
            board::choose("--board", board.as_deref(), board_identifier.as_deref()).and_then(
                |choice| {
                    device::flash_command(&device::FlashArguments {
                        board: &choice.manifest,
                        port: port.as_deref(),
                        board_identifier: choice.board_identifier.as_deref(),
                        erase_all,
                        no_verify,
                        baud_rate,
                        progress,
                        json,
                        record: record.as_deref(),
                        replay: replay.as_deref(),
                        volume: volume.as_deref(),
                        usb_device: usb_device.as_deref(),
                    })
                },
            ),
        ),
        Command::Read {
            board,
            port,
            usb_device,
            board_identifier,
            partition,
            address,
            size,
            output,
            force,
            baud_rate,
            no_stub,
            progress,
            json,
            record,
            replay,
        } => (
            Mode::document(json),
            board::choose("--board", board.as_deref(), board_identifier.as_deref()).and_then(
                |choice| {
                    read::read_command(&read::ReadArguments {
                        board: &choice.manifest,
                        port: port.as_deref(),
                        usb_device: usb_device.as_deref(),
                        board_identifier: choice.board_identifier.as_deref(),
                        partition: partition.as_deref(),
                        address: address.as_deref(),
                        size: size.as_deref(),
                        output: &output,
                        force,
                        baud_rate,
                        no_stub,
                        progress,
                        json,
                        record: record.as_deref(),
                        replay: replay.as_deref(),
                    })
                },
            ),
        ),
        Command::Detect {
            port,
            usb_device,
            protocol,
            progress,
            json,
            record,
            replay,
        } => (
            Mode::document(json),
            device::detect_command(&device::DetectArguments {
                port: port.as_deref(),
                usb_device: usb_device.as_deref(),
                protocol,
                progress,
                json,
                record: record.as_deref(),
                replay: replay.as_deref(),
            }),
        ),
        Command::Monitor {
            port,
            board,
            board_identifier,
            baud_rate,
            raw,
            reset,
            elf,
            json,
            progress,
            until,
            fail_on,
            timeout,
            replay,
        } => (
            if json { Mode::JsonLines } else { Mode::Human },
            board::choose_optional("--board", board.as_deref(), board_identifier.as_deref())
                .and_then(|choice| {
                    device::monitor_command(&device::MonitorArguments {
                        port: port.as_deref(),
                        board: choice.as_ref().map(|choice| choice.manifest.as_path()),
                        board_identifier: choice
                            .as_ref()
                            .and_then(|choice| choice.board_identifier.as_deref()),
                        baud_rate,
                        raw,
                        reset,
                        elf: elf.as_deref(),
                        json,
                        progress,
                        replay: replay.as_deref(),
                        end: monitor::end::EndArguments {
                            until: until.as_deref(),
                            fail_on: &fail_on,
                            timeout: timeout.as_deref(),
                        },
                    })
                }),
        ),
        Command::Run {
            image,
            board,
            board_identifier,
            port,
            erase_all,
            no_verify,
            baud_rate,
            flash_baud_rate,
            no_monitor,
            raw,
            json,
            progress,
            until,
            fail_on,
            timeout,
            replay,
            ..
        } => (
            if json && !no_monitor {
                Mode::JsonLines
            } else {
                Mode::document(json)
            },
            board::choose("--board", board.as_deref(), board_identifier.as_deref()).and_then(
                |choice| {
                    // The parser requires the image; `--list-targets` needs `--remote`, which
                    // main_with handles.
                    let image = image.as_deref().ok_or_else(|| {
                        Failure::Input("nanoflash run needs the image to flash".to_string())
                    })?;
                    run::run_command(&run::RunArguments {
                        image,
                        board: &choice.manifest,
                        board_identifier: choice.board_identifier.as_deref(),
                        port: port.as_deref(),
                        erase_all,
                        no_verify,
                        baud_rate,
                        flash_baud_rate,
                        no_monitor,
                        raw,
                        json,
                        progress,
                        replay: replay.as_deref(),
                        end: monitor::end::EndArguments {
                            until: until.as_deref(),
                            fail_on: &fail_on,
                            timeout: timeout.as_deref(),
                        },
                    })
                },
            ),
        ),
        Command::Image { command } => match command {
            ImageCommand::Build {
                board,
                board_identifier,
                output,
                format,
                fill,
                flash_size,
                json,
            } => (
                Mode::document(json),
                board::choose("--board", board.as_deref(), board_identifier.as_deref()).and_then(
                    |choice| {
                        image::build(
                            &choice.manifest,
                            choice.board_identifier.as_deref(),
                            &output,
                            format == ImageFormat::Uf2,
                            fill,
                            flash_size.as_deref(),
                            json,
                        )
                    },
                ),
            ),
        },
    }
}

/// Write `text` and return `code`; a closed pipe ends quietly with `code`.
fn emit(destination: &mut impl Write, text: &str, code: u8) -> ExitCode {
    match destination
        .write_all(text.as_bytes())
        .and_then(|()| destination.flush())
    {
        Err(error) if error.kind() != ErrorKind::BrokenPipe => ExitCode::from(1),
        _ => ExitCode::from(code),
    }
}

/// Whether the output of `--json` of the command in `raw` is JSON lines, not one document.
fn json_lines_command(raw: &[OsString]) -> bool {
    let has = |name: &str| raw.iter().any(|argument| argument == name);
    match raw.first() {
        Some(command) if command == "monitor" => true,
        Some(command) if command == "run" => !has("--no-monitor") && !has("--list-targets"),
        _ => false,
    }
}

/// Report an argument error: help and version succeed, anything else exits 1, as JSON when
/// `--json` was given. The JSON message is the bare error, without the usage text.
fn argument_error(error: ArgumentError<'_>, raw: &[OsString]) -> ExitCode {
    if error.is_help() || error.is_version() {
        return emit(&mut io::stdout().lock(), &format!("{error}\n"), 0);
    }
    if raw.iter().any(|argument| argument == "--json") {
        let message = error.to_string().trim_end().to_string();
        let failure = Failure::Input(message);
        // The output of `monitor --json` and of `run --json` is JSON lines: a failure is its
        // last line. `run --no-monitor --json` and `run --list-targets --json` write a document.
        let text = if json_lines_command(raw) {
            json_line(SystemTime::now(), &Record::Error(&failure.objects()))
        } else {
            failure.json()
        };
        emit(&mut io::stdout().lock(), &text, 1)
    } else {
        // Subcommand errors carry the usage of the top-level command, the most specific one.
        let report = error.with_usage(Arguments::USAGE);
        emit(&mut io::stderr().lock(), &format!("error: {report}\n"), 1)
    }
}
