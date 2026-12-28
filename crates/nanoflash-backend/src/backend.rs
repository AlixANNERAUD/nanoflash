//! What every flashing backend offers: connect, erase, write, verify, read and reset, with
//! progress.

use alloc::string::String;
use alloc::vec::Vec;

use serde::Serialize;

use crate::error::Error;
use nanoflash_layout::manifest::Protocol;
use nanoflash_layout::transport::{DeviceFilter, UsbIdentity};

/// One image to write: its name for messages, where it goes and its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment<'a> {
    /// The name of the image, for messages and progress.
    pub label: &'a str,
    /// The flash offset of its first byte.
    pub offset: u64,
    /// Its bytes.
    pub data: &'a [u8],
}

/// A range of flash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    /// The flash offset of the first byte.
    pub offset: u64,
    /// The number of bytes.
    pub size: u64,
}

/// Receives the bytes of a flash read, chunk by chunk.
///
/// The library never holds a whole flash in memory: a backend hands each chunk to the sink as it
/// arrives, and the sink decides what to do with it (write it to a file, for example).
pub trait ReadSink {
    /// Takes `chunk`, whose first byte is at the flash offset `offset`.
    ///
    /// Chunks come in order of offset and cover the region of the read once, without gaps. A sink
    /// that fails returns what went wrong; the read stops.
    fn write(&mut self, offset: u64, chunk: &[u8]) -> Result<(), String>;
}

impl<F: FnMut(u64, &[u8]) -> Result<(), String>> ReadSink for F {
    fn write(&mut self, offset: u64, chunk: &[u8]) -> Result<(), String> {
        self(offset, chunk)
    }
}

/// Hands `chunk` at the flash offset `offset` to `sink`; a failure of the sink becomes
/// [`Error::ReadOutput`].
pub fn deliver_chunk(sink: &mut dyn ReadSink, offset: u64, chunk: &[u8]) -> Result<(), Error> {
    sink.write(offset, chunk)
        .map_err(|message| Error::ReadOutput { offset, message })
}

/// What a backend is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum Stage {
    /// Resetting into the bootloader and detecting the chip.
    Connecting,
    /// Erasing flash.
    Erasing,
    /// Writing images.
    Writing,
    /// Checking what was written.
    Verifying,
    /// Reading flash.
    Reading,
    /// Resetting into the application.
    Resetting,
}

/// How far a stage has gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ProgressEvent {
    /// The stage.
    pub stage: Stage,
    /// The flash offset the stage works on.
    pub offset: u64,
    /// The bytes done so far.
    pub done: u64,
    /// The bytes the stage handles in all.
    pub total: u64,
}

/// Receives progress events and messages from a backend.
pub trait Progress {
    /// A stage moved on.
    fn report(&mut self, event: ProgressEvent);

    /// Something the user may want to know, such as a setting the backend could not apply.
    fn message(&mut self, text: &str) {
        let _ = text;
    }

    /// A flash has passed every check, and the next command erases or writes it.
    ///
    /// The flash operations of `nanoflash::flash` call this once, before the first such command. A
    /// failure without this call left the flash as it was.
    fn flash_changing(&mut self) {}
}

impl Progress for () {
    fn report(&mut self, _event: ProgressEvent) {}
}

impl<F: FnMut(ProgressEvent)> Progress for F {
    fn report(&mut self, event: ProgressEvent) {
        self(event);
    }
}

/// What `connect` found out about the board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChipInformation {
    /// The protocol the backend speaks.
    pub protocol: Protocol,
    /// The chip, such as `esp32-s3`.
    pub chip: String,
    /// The size of the flash in bytes, when the backend could read it.
    pub flash_size: Option<u64>,
    /// Whether the chip only accepts the commands of the secure download mode.
    pub secure_download_mode: bool,
    /// The USB identity of the port, when it has one.
    pub usb: Option<UsbIdentity>,
    /// The lowest flash offset the bootloader writes, when it protects the flash below it
    /// (SAM-BA bootloaders protect themselves); `None` when the whole flash is writable.
    pub writable_from: Option<u64>,
    /// The end of the flash the bootloader writes, when it sits at the top of the flash (AVR
    /// bootloaders); `None` when the flash up to `flash_size` is writable.
    pub writable_to: Option<u64>,
    /// Whether the bootloader erases from an offset to the end of flash, never a region alone
    /// (the SAMD21's SAM-BA bootloader): every erase must then end at the end of flash.
    pub erases_to_end: bool,
}

/// A flashing backend.
// Futures are not Send: browser APIs are single-threaded
// (docs/src/explanation/design-decisions.md, Constraints).
#[allow(async_fn_in_trait)]
pub trait Backend {
    /// Resets the board into its bootloader and detects the chip.
    async fn connect(&mut self) -> Result<ChipInformation, Error>;

    /// Erases `region`, reporting through `progress` how far it went when the backend can tell.
    async fn erase(&mut self, region: Region, progress: &mut dyn Progress) -> Result<(), Error>;

    /// Writes `segments`, in order.
    async fn write(
        &mut self,
        segments: &[Segment<'_>],
        progress: &mut dyn Progress,
    ) -> Result<(), Error>;

    /// Checks that the flash holds `segments`.
    async fn verify(
        &mut self,
        segments: &[Segment<'_>],
        progress: &mut dyn Progress,
    ) -> Result<(), Error>;

    /// Reads `region` and hands its bytes to `sink` in order, reporting `Stage::Reading`.
    ///
    /// Reading is not limited to the flash the bootloader writes: the bootloader itself can be
    /// read. The caller checks that `region` lies in the flash. A backend whose protocol has no
    /// command that reads the flash refuses with [`Error::ReadNotSupported`], which names its
    /// protocol.
    async fn read(
        &mut self,
        region: Region,
        sink: &mut dyn ReadSink,
        progress: &mut dyn Progress,
    ) -> Result<(), Error>;

    /// Leaves the bootloader and starts the application.
    async fn reset_to_application(&mut self) -> Result<(), Error>;

    /// Checks, after `connect` and before anything is erased or written, a whole flash as
    /// `nanoflash::flash::flash` sends it: `erase_all` (`--erase-all`), then `erases` in
    /// order, then `segments` in order, one `write` each. A backend whose bootloader only takes
    /// erases and writes in some order (the Mega 2560's) refuses here a flash it would refuse
    /// part-way; the others accept any, and check each call again.
    fn check_plan(
        &self,
        erase_all: Option<Region>,
        erases: &[Region],
        segments: &[Segment<'_>],
    ) -> Result<(), Error> {
        let _ = (erase_all, erases, segments);
        Ok(())
    }
}

/// How every backend connects.
#[derive(Debug, Clone, Default)]
pub struct BackendOptions {
    /// The baud rate to switch to after connecting; `None` lets the backend choose. The
    /// Espressif backend then uses 460800 through a USB-to-UART bridge, and 115200 on
    /// USB-Serial-JTAG and the ESP32-C2, which keep 115200 whatever is requested. On STK500v1
    /// and STK500v2, the rate of the bootloader (by default 115200, then 57600 on STK500v1);
    /// ignored on AVR109.
    pub baud_rate: Option<u32>,
    /// The USB identities the board shows in its bootloader, for resets that re-enumerate;
    /// `flash` fills it from the manifest when empty.
    pub bootloader_devices: Vec<DeviceFilter>,
    /// Do not load a flasher stub to read the flash: read through the ROM loader, which is
    /// slower. Only the Espressif backend has a stub, and only with the feature `espressif-stub`
    /// (the command enables it). The other backends ignore this.
    pub no_stub: bool,
}
