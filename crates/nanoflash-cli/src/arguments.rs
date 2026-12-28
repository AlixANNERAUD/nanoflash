//! The options of the commands that talk to a device, as the parser reads them.
//!
//! The commands take these structures as they are. The options that `flash`, `read` and `detect`
//! share, with the same help text, are in [`Reporting`]. A relation between options
//! (`conflicts_with`, `requires`) cannot cross the boundary of a flattened structure, so an option
//! that other options refuse stays in the structure of its command, as `replay` does.

use crate::monitor::end::EndArguments;
use crate::{ProgressFormat, ProtocolArgument};
use getargs_derive::GetArgs;
use std::path::PathBuf;

/// How a command reports its work: on standard error, as JSON, and as a recorded session.
#[derive(Debug, GetArgs)]
pub(crate) struct Reporting {
    /// How to report progress on standard error; quiet with --json.
    #[arg(long, value_enum)]
    pub(crate) progress: Option<ProgressFormat>,
    /// Print one JSON document instead of sentences.
    #[arg(long)]
    pub(crate) json: bool,
    #[arg(long, hide)]
    pub(crate) record: Option<PathBuf>,
}

#[derive(Debug, GetArgs)]
pub(crate) struct FlashArguments {
    /// The board manifest (TOML or JSON); by default the board of the Cargo package.
    #[arg(long, value_name = "MANIFEST")]
    pub(crate) board: Option<PathBuf>,
    /// The serial port; by default the only one that suits the board. Repeat it to flash several boards at the same time. For a board with a UF2 bootloader it is the port to touch at 1200 baud when the board has the reset "uf2-touch-1200".
    #[arg(long, conflicts_with = "replay")]
    pub(crate) port: Vec<String>,
    /// Flash every serial port that suits the board, all at the same time, with one result for each.
    #[arg(
        long,
        conflicts_with = "port",
        conflicts_with = "replay",
        conflicts_with = "usb_device",
        conflicts_with = "volume"
    )]
    pub(crate) all_ports: bool,
    /// The directory where the system mounted the drive of a UF2 bootloader; by default the FAT drive that has INFO_UF2.TXT.
    #[arg(long, value_name = "DIRECTORY", conflicts_with = "replay")]
    pub(crate) volume: Option<PathBuf>,
    /// The USB device of a board with the protocol dfu, picoboot or flip, as VENDOR:PRODUCT or VENDOR:PRODUCT:SERIAL in hexadecimal; by default the only USB device that the board lists.
    #[arg(
        long,
        value_name = "DEVICE",
        conflicts_with = "port",
        conflicts_with = "volume",
        conflicts_with = "replay"
    )]
    pub(crate) usb_device: Option<String>,
    /// The board of the manifest to flash, when the device cannot tell; by default the one the Cargo package names.
    #[arg(long)]
    pub(crate) board_identifier: Option<String>,
    /// Erase the whole flash of the chip before writing; on SAM-BA, all of it after the bootloader; on AVR, the flash below the bootloader.
    #[arg(long)]
    pub(crate) erase_all: bool,
    /// Do not check what was written.
    #[arg(long)]
    pub(crate) no_verify: bool,
    /// Refuse to flash, before the first erase, unless the chip holds the partition table of this file, a whole table. Nothing may then write or erase the table; the table that a layout generates must be the same one and is not written. Espressif boards only.
    #[arg(long, value_name = "FILE")]
    pub(crate) expect_partition_table: Option<PathBuf>,
    /// The flash offset of the table for --expect-partition-table, such as 0x8000 [default: 0x8000].
    #[arg(long, value_name = "OFFSET", requires = "expect_partition_table")]
    pub(crate) partition_table_offset: Option<String>,
    /// The baud rate to flash at [default: 460800 through a UART bridge, 115200 on USB-Serial-JTAG; ignored on SAM-BA; the bootloader's rate on STK500v1 (default 115200, then 57600) and STK500v2 (115200), ignored on AVR109; 115200 on stm32-serial].
    #[arg(long)]
    pub(crate) baud_rate: Option<u32>,
    #[command(flatten)]
    pub(crate) reporting: Reporting,
    #[arg(long, hide)]
    pub(crate) replay: Vec<PathBuf>,
}

#[derive(Debug, GetArgs)]
pub(crate) struct ReadArguments {
    /// The board manifest (TOML or JSON); by default the board of the Cargo package.
    #[arg(long, value_name = "MANIFEST")]
    pub(crate) board: Option<PathBuf>,
    /// The serial port; by default the only one that suits the board.
    #[arg(long, conflicts_with = "replay")]
    pub(crate) port: Option<String>,
    /// The USB device of a board with the protocol dfu, picoboot or flip, as VENDOR:PRODUCT or VENDOR:PRODUCT:SERIAL in hexadecimal; by default the only USB device that the board lists.
    #[arg(
        long,
        value_name = "DEVICE",
        conflicts_with = "port",
        conflicts_with = "replay"
    )]
    pub(crate) usb_device: Option<String>,
    /// The board of the manifest to read, when the device cannot tell; by default the one the Cargo package names.
    #[arg(long)]
    pub(crate) board_identifier: Option<String>,
    /// Read this partition of the layout of the board, placed for the flash of the chip; by default the whole flash.
    #[arg(long, value_name = "NAME", conflicts_with = "address")]
    pub(crate) partition: Option<String>,
    /// The flash offset to start reading at, such as 0x7000; needs --size.
    #[arg(long, value_name = "OFFSET", requires = "size")]
    pub(crate) address: Option<String>,
    /// The number of bytes to read, such as 4096 or 32 KiB; needs --address.
    #[arg(long, value_name = "SIZE", requires = "address")]
    pub(crate) size: Option<String>,
    /// The file to write; it is written whole or not at all.
    #[arg(long, value_name = "FILE")]
    pub(crate) output: PathBuf,
    /// Replace the output file when it exists.
    #[arg(long)]
    pub(crate) force: bool,
    /// The baud rate to read at, as --baud-rate of flash.
    #[arg(long)]
    pub(crate) baud_rate: Option<u32>,
    /// Read an Espressif chip through its ROM loader, without loading the flasher stub into its RAM: slower. The other chips ignore it.
    #[arg(long)]
    pub(crate) no_stub: bool,
    #[command(flatten)]
    pub(crate) reporting: Reporting,
    #[arg(long, hide)]
    pub(crate) replay: Option<PathBuf>,
}

#[derive(Debug, GetArgs)]
pub(crate) struct DetectArguments {
    /// The serial port. Not needed with --replay, with --usb-device or with --protocol dfu, picoboot or flip.
    #[arg(long, conflicts_with = "replay", conflicts_with = "usb_device")]
    pub(crate) port: Option<String>,
    /// The USB device of the protocol dfu, picoboot or flip, as VENDOR:PRODUCT or VENDOR:PRODUCT:SERIAL in hexadecimal; by default the only device 0483:df11 (the system bootloader of an STM32) for dfu, 2e8a:0003 or 2e8a:000f (an RP2040 or an RP2350 in BOOTSEL mode) for picoboot, and 03eb:2fef (an ATmega16U2 in FLIP DFU mode) for flip.
    #[arg(
        long,
        value_name = "DEVICE",
        conflicts_with = "port",
        conflicts_with = "replay"
    )]
    pub(crate) usb_device: Option<String>,
    /// The protocol of the device, when its USB identity does not tell. With --replay, "dfu", "picoboot" and "flip" tell that the transcript is a USB session.
    #[arg(long, value_enum)]
    pub(crate) protocol: Option<ProtocolArgument>,
    #[command(flatten)]
    pub(crate) reporting: Reporting,
    #[arg(long, hide)]
    pub(crate) replay: Option<PathBuf>,
}

#[derive(Debug, GetArgs)]
pub(crate) struct MonitorArguments {
    /// The serial port; by default the only one that suits the board, else the only USB serial port.
    #[arg(long, conflicts_with = "replay")]
    pub(crate) port: Option<String>,
    /// The board manifest (TOML or JSON): its USB identities find the port; --reset uses its protocol and reset sequence. By default the board of the Cargo package, if it names one.
    #[arg(long, value_name = "MANIFEST")]
    pub(crate) board: Option<PathBuf>,
    /// The board of the manifest, when it has several; by default the one the Cargo package names.
    #[arg(long)]
    pub(crate) board_identifier: Option<String>,
    /// The baud rate of the serial output.
    #[arg(long, default_value_t = 115_200)]
    pub(crate) baud_rate: u32,
    /// Send each key as it is typed instead of a line at a time; Ctrl-C quits. When standard input is not a terminal, send its bytes unchanged.
    #[arg(long)]
    pub(crate) raw: bool,
    /// Reset the board into its application first, through its bootloader.
    #[arg(long)]
    pub(crate) reset: bool,
    /// Decode the defmt frames of this firmware's ELF file in the output.
    #[arg(long, value_name = "FILE")]
    pub(crate) elf: Option<PathBuf>,
    /// Print one JSON object per line of output, with its time.
    #[arg(long)]
    pub(crate) json: bool,
    /// How to report the progress of --reset on standard error; quiet with --json.
    #[arg(long, value_enum)]
    pub(crate) progress: Option<ProgressFormat>,
    /// End the run, and pass, when a line of output contains this text (a plain substring); exit code 5 if --timeout passes first.
    #[arg(long, value_name = "TEXT")]
    pub(crate) until: Option<String>,
    /// End the run, and fail with exit code 4, when a line contains this text (repeatable); checked before --until.
    #[arg(long, value_name = "TEXT")]
    pub(crate) fail_on: Vec<String>,
    /// The time limit, such as 30s, 2m or 1h: with --until the run fails with exit code 5, with --expect a script that did not finish fails with exit code 5, else the run ends and passes if a device was open all the time.
    #[arg(long, value_name = "DURATION")]
    pub(crate) timeout: Option<String>,
    /// Run the script of this file against the output of the device: send, expect, answer when the device is quiet. The run passes when the script ends; a step that does not finish gives exit code 5. The keyboard sends nothing.
    #[arg(
        long,
        value_name = "FILE",
        conflicts_with = "until",
        conflicts_with = "raw"
    )]
    pub(crate) expect: Option<PathBuf>,
    #[arg(long, hide)]
    pub(crate) replay: Option<PathBuf>,
}

#[derive(Debug, GetArgs)]
pub(crate) struct RunArguments {
    /// The firmware to flash: the ELF file Cargo builds, or a binary or Intel HEX image.
    #[arg(
        required_unless_present = "list_targets",
        conflicts_with = "list_targets"
    )]
    pub(crate) image: Option<PathBuf>,
    /// The board manifest (TOML or JSON): the image replaces the one of its "firmware" partition. By default the board of the Cargo package.
    #[arg(long, value_name = "MANIFEST")]
    pub(crate) board: Option<PathBuf>,
    /// The board of the manifest, when it has several; by default the one the Cargo package names.
    #[arg(long)]
    pub(crate) board_identifier: Option<String>,
    /// The serial port; by default the only one that suits the board.
    #[arg(long, conflicts_with = "replay")]
    pub(crate) port: Option<String>,
    /// Erase the whole flash of the chip before writing; on SAM-BA, all of it after the bootloader; on AVR, the flash below the bootloader.
    #[arg(long)]
    pub(crate) erase_all: bool,
    /// Do not check what was written.
    #[arg(long)]
    pub(crate) no_verify: bool,
    /// The baud rate of the serial output.
    #[arg(long, default_value_t = 115_200)]
    pub(crate) baud_rate: u32,
    /// The baud rate to flash at, as --baud-rate of flash.
    #[arg(long)]
    pub(crate) flash_baud_rate: Option<u32>,
    /// Only flash: do not watch the serial output afterwards.
    #[arg(long)]
    pub(crate) no_monitor: bool,
    /// Send input as it comes, not by line: the keys of a terminal (Ctrl-C quits) or the bytes of a pipe, also with --remote.
    #[arg(long, conflicts_with = "no_monitor")]
    pub(crate) raw: bool,
    /// Print one JSON document with --no-monitor, else one JSON object per line, with its time.
    #[arg(long)]
    pub(crate) json: bool,
    /// How to report the progress of flashing on standard error; quiet with --json.
    #[arg(long, value_enum)]
    pub(crate) progress: Option<ProgressFormat>,
    /// End the run, and pass, when a line of output contains this text (a plain substring); exit code 5 if --timeout passes first.
    #[arg(long, value_name = "TEXT", conflicts_with = "no_monitor")]
    pub(crate) until: Option<String>,
    /// End the run, and fail with exit code 4, when a line contains this text (repeatable); checked before --until.
    #[arg(long, value_name = "TEXT", conflicts_with = "no_monitor")]
    pub(crate) fail_on: Vec<String>,
    /// The time limit of the monitor, from the end of flashing, such as 30s, 2m or 1h: with --until the run fails with exit code 5, with --expect a script that did not finish fails with exit code 5, else the run ends and passes if a device was open all the time.
    #[arg(long, value_name = "DURATION", conflicts_with = "no_monitor")]
    pub(crate) timeout: Option<String>,
    /// Run the script of this file against the output of the device: send, expect, answer when the device is quiet. The run passes when the script ends; a step that does not finish gives exit code 5. The keyboard sends nothing.
    #[arg(
        long,
        value_name = "FILE",
        conflicts_with = "until",
        conflicts_with = "raw",
        conflicts_with = "no_monitor"
    )]
    pub(crate) expect: Option<PathBuf>,
    #[arg(long, hide)]
    pub(crate) replay: Option<PathBuf>,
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
        conflicts_with = "replay",
        conflicts_with = "expect"
    )]
    pub(crate) remote: Option<String>,
    /// The name of the target of the server that runs the image.
    #[arg(long, value_name = "NAME", requires = "remote")]
    pub(crate) target: Option<String>,
    /// Print the targets of the server and whether each is busy, then stop.
    #[arg(long, requires = "remote")]
    pub(crate) list_targets: bool,
    /// The longest total time to wait for a place when the queue of the server is full, such as 5m; by default the command does not wait.
    #[arg(long, value_name = "DURATION", requires = "remote")]
    pub(crate) queue_wait: Option<String>,
}

impl MonitorArguments {
    /// The end conditions, as the user wrote them.
    pub(crate) fn end(&self) -> EndArguments<'_> {
        EndArguments {
            until: self.until.as_deref(),
            fail_on: &self.fail_on,
            timeout: self.timeout.as_deref(),
        }
    }
}

impl RunArguments {
    /// The end conditions, as the user wrote them.
    pub(crate) fn end(&self) -> EndArguments<'_> {
        EndArguments {
            until: self.until.as_deref(),
            fail_on: &self.fail_on,
            timeout: self.timeout.as_deref(),
        }
    }
}
