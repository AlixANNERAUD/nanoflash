//! The PICOBOOT backend over the bulk transfers of a USB device.

use alloc::format;
use alloc::string::{String, ToString};

use nanoflash_backend::backend::{Backend, ChipInformation, Progress, ReadSink, Region, Segment};
use nanoflash_backend::error::Error;
use nanoflash_layout::manifest::{Protocol, ResetSequence};
use nanoflash_layout::transport::UsbDevice;

use crate::command::Command;
use crate::device_error;
use crate::interface;
use crate::link::Link;
use flash::CHIP_SELECT;

mod flash;
mod wrap;

pub use flash::{FLASH_BASE, MAXIMUM_FLASH, SECTOR};

/// The address of the version of the boot ROM: `Mu`, the major and the minor version.
const ROM_VERSION: u32 = 0x10;
/// The item `CHIP_INFO` of `GET_INFO`: the package and the identifier of the chip.
const CHIP_INFO: u32 = 0x01;
/// The item `FLASH_DEV_INFO` of `GET_INFO`: the size of the flash of each chip select.
const FLASH_DEV_INFO: u32 = 0x08;

/// A connection to the PICOBOOT interface of an RP2350 in BOOTSEL mode.
///
/// The flash offset 0 is the address `0x10000000`. The boot ROM does not tell the size of the
/// flash, so `connect` reports none and the layout gives it. The boot ROM has a limit for the
/// addresses, 16 MiB unless the OTP of the chip says another size: `connect` reports it as
/// `writable_to`.
pub struct PicobootBackend<D: UsbDevice> {
    device: D,
    /// Set by a successful `connect`.
    link: Option<Link>,
    /// The end of the flash that the boot ROM lets PICOBOOT use.
    limit: u64,
    /// The lowest offset that the session wrote, when each write and each check ended well.
    updated: Option<u64>,
}

impl<D: UsbDevice> PicobootBackend<D> {
    /// A backend over `device`, a device in BOOTSEL mode. A PICOBOOT board has no reset into its
    /// bootloader: only no reset or the reset `none` apply.
    pub fn new(device: D, reset: Option<ResetSequence>) -> Result<Self, Error> {
        match reset {
            None | Some(ResetSequence::None) => Ok(PicobootBackend {
                device,
                link: None,
                limit: MAXIMUM_FLASH,
                updated: None,
            }),
            Some(sequence) => Err(Error::UnsupportedReset {
                protocol: Protocol::Picoboot,
                reset: sequence.name().into(),
            }),
        }
    }

    /// The status that ended the last command, 0 without one.
    fn last_status(&self) -> u32 {
        self.link.as_ref().map_or(0, |link| link.last_status)
    }

    /// Runs one command on the connected device.
    pub(super) async fn command(
        &mut self,
        command: Command,
        output: &[u8],
        input: &mut [u8],
    ) -> Result<(), Error> {
        let link = self.link.as_mut().ok_or(Error::NotConnected {
            protocol: Protocol::Picoboot,
        })?;
        link.run(&mut self.device, &command, output, input).await
    }

    /// Finds the PICOBOOT interface, identifies the chip and takes the exclusive access to the
    /// flash. It tells the chip, its revision and its identifier to `progress`.
    ///
    /// The BOOTSEL drive of the board takes no file while the backend has the exclusive access:
    /// call `release` when the board stays in BOOTSEL mode. A device that `connect` refuses keeps
    /// its drive.
    pub async fn connect(&mut self, progress: &mut dyn Progress) -> Result<ChipInformation, Error> {
        self.link = None;
        self.updated = None;
        let descriptor = interface::read_configuration(&mut self.device).await?;
        let found = interface::find(&descriptor)?;
        self.device.select_interface(found.number, 0).await?;
        let mut link = Link::new(found);
        link.reset(&mut self.device).await?;
        self.link = Some(link);
        let mut version = [0u8; 4];
        self.command(Command::read(ROM_VERSION, 4), &[], &mut version)
            .await?;
        let [first, second, major, minor] = version;
        let refusal = match (&[first, second], major) {
            (b"Mu", 2) => None,
            (b"Mu", 1) => Some(format!(
                "the device is an RP2040 (boot ROM 1.{minor}): nanoflash writes the RP2040 through its BOOTSEL drive, with the protocol uf2, not through PICOBOOT"
            )),
            _ => Some(format!(
                "the boot ROM of the device says the version bytes {version:02x?} at 0x10, and nanoflash knows the RP2350 only (\"Mu\", then 2)"
            )),
        };
        if let Some(message) = refusal {
            self.link = None;
            return Err(device_error(message));
        }
        if let Some(link) = &mut self.link {
            link.claim(&mut self.device).await?;
        }
        let mut information = [0u8; 32];
        self.command(
            Command::system_information(CHIP_INFO | FLASH_DEV_INFO, 32),
            &[],
            &mut information,
        )
        .await?;
        progress.message(&describe(minor, &information));
        let limit = flash_limit(&information);
        self.limit = limit.unwrap_or(MAXIMUM_FLASH);
        Ok(ChipInformation {
            protocol: Protocol::Picoboot,
            chip: "rp2350".to_string(),
            flash_size: None,
            secure_download_mode: false,
            usb: Some(self.device.identity()),
            writable_from: None,
            writable_to: limit,
            erases_to_end: false,
        })
    }
    /// Releases the exclusive access to the flash, so that the BOOTSEL drive takes files again.
    pub async fn release(&mut self) -> Result<(), Error> {
        match &mut self.link {
            Some(link) => link.release(&mut self.device).await,
            None => Ok(()),
        }
    }
}

/// The word `index` of an answer, 0 after its end.
fn word(information: &[u8], index: usize) -> u32 {
    let words = information.as_chunks::<4>().0;
    words.get(index).copied().map_or(0, u32::from_le_bytes)
}

/// The end of the flash that the boot ROM lets PICOBOOT use, from the item `FLASH_DEV_INFO`: the
/// size of the flash of chip select 0 is in the bits 8 to 11, and the size of chip select 1, whose
/// addresses start at 16 MiB, in the bits 12 to 15. The size `n` is 4 KiB shifted left by `n`, and
/// 0 is no flash. `None` when the answer does not have the item.
fn flash_limit(information: &[u8]) -> Option<u64> {
    let items = CHIP_INFO | FLASH_DEV_INFO;
    if word(information, 0) < 5 || word(information, 1) & items != items {
        return None;
    }
    let sizes = word(information, 5);
    let size = |shift: u32| match sizes >> shift & 0xf {
        0 => 0,
        size => (0x1000u64 << size).min(CHIP_SELECT),
    };
    Some(match size(8) {
        CHIP_SELECT => CHIP_SELECT + size(12),
        first => first,
    })
}

/// The text of the chip that `GET_INFO` describes: the package, the revision and the identifier.
fn describe(minor: u8, information: &[u8]) -> String {
    let word = |index: usize| word(information, index);
    let revision = match minor {
        2..=4 => format!("revision A{minor}"),
        _ => format!("boot ROM 2.{minor}"),
    };
    if word(0) < 4 || word(1) & CHIP_INFO == 0 {
        return format!(
            "found an RP2350, {revision}; the boot ROM does not tell the size of the flash"
        );
    }
    // The boot ROM of the A2 reads the package as zero (erratum RP2350-E23).
    let package = match (minor, word(2)) {
        (0..=2, _) => "RP2350",
        (_, 1) => "RP2350A",
        _ => "RP2350B",
    };
    let identifier = u64::from(word(3)) | u64::from(word(4)) << 32;
    format!(
        "found an {package}, {revision}, chip identifier 0x{identifier:016x}; the boot ROM does not tell the size of the flash"
    )
}

impl<D: UsbDevice> Backend for PicobootBackend<D> {
    async fn connect(&mut self) -> Result<ChipInformation, Error> {
        PicobootBackend::connect(self, &mut ()).await
    }

    async fn erase(&mut self, region: Region, progress: &mut dyn Progress) -> Result<(), Error> {
        PicobootBackend::erase(self, region, progress).await
    }

    async fn write(
        &mut self,
        segments: &[Segment<'_>],
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        PicobootBackend::write(self, segments, progress).await
    }

    async fn verify(
        &mut self,
        segments: &[Segment<'_>],
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        PicobootBackend::verify(self, segments, progress).await
    }

    async fn read(
        &mut self,
        region: Region,
        sink: &mut dyn ReadSink,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        PicobootBackend::read(self, region, sink, progress).await
    }

    async fn reset_to_application(&mut self) -> Result<(), Error> {
        PicobootBackend::reset_to_application(self).await
    }

    fn check_plan(
        &self,
        erase_all: Option<Region>,
        erases: &[Region],
        segments: &[Segment<'_>],
    ) -> Result<(), Error> {
        for region in erase_all.iter().chain(erases) {
            flash::check_range("the erase", region.offset, region.size, self.limit, true)?;
        }
        flash::check_segments(segments, self.limit)
    }
}

#[cfg(test)]
mod tests;
