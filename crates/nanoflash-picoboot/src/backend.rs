//! The PICOBOOT backend over the bulk transfers of a USB device.

use alloc::format;
use alloc::string::{String, ToString};

use nanoflash_backend::backend::{ChipInformation, Progress};
use nanoflash_backend::error::Error;
use nanoflash_layout::manifest::{Protocol, ResetSequence};
use nanoflash_layout::transport::UsbDevice;

use crate::command::Command;
use crate::device_error;
use crate::interface;
use crate::link::Link;

/// The address of the version of the boot ROM: `Mu`, the major and the minor version.
const ROM_VERSION: u32 = 0x10;
/// The item `CHIP_INFO` of `GET_INFO`: the package and the identifier of the chip.
const CHIP_INFO: u32 = 0x01;

/// A connection to the PICOBOOT interface of an RP2350 in BOOTSEL mode.
///
/// The flash offset 0 is the address `0x10000000`. The boot ROM does not tell the size of the
/// flash, so `connect` reports none and the layout gives it.
pub struct PicobootBackend<D: UsbDevice> {
    device: D,
    /// Set by a successful `connect`.
    link: Option<Link>,
}

impl<D: UsbDevice> PicobootBackend<D> {
    /// A backend over `device`, a device in BOOTSEL mode. A PICOBOOT board has no reset into its
    /// bootloader: only no reset or the reset `none` apply.
    pub fn new(device: D, reset: Option<ResetSequence>) -> Result<Self, Error> {
        match reset {
            None | Some(ResetSequence::None) => Ok(PicobootBackend { device, link: None }),
            Some(sequence) => Err(Error::UnsupportedReset {
                protocol: Protocol::Picoboot,
                reset: sequence.name().into(),
            }),
        }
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
            Command::system_information(CHIP_INFO, 32),
            &[],
            &mut information,
        )
        .await?;
        progress.message(&describe(minor, &information));
        Ok(ChipInformation {
            protocol: Protocol::Picoboot,
            chip: "rp2350".to_string(),
            flash_size: None,
            secure_download_mode: false,
            usb: Some(self.device.identity()),
            writable_from: None,
            writable_to: None,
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

/// The text of the chip that `GET_INFO` describes: the package, the revision and the identifier.
fn describe(minor: u8, information: &[u8]) -> String {
    let word = |index: usize| -> u32 {
        information
            .get(index * 4..index * 4 + 4)
            .and_then(|bytes| bytes.try_into().ok())
            .map_or(0, u32::from_le_bytes)
    };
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

#[cfg(test)]
mod tests;
