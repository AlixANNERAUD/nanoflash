//! The DFU backend: DFU 1.1 and DfuSe over the control transfers of a USB device.

mod connect;
mod dfuse;
mod download;
mod plan;
#[cfg(test)]
mod tests;
mod upload;
mod write;

use alloc::string::String;
use alloc::vec::Vec;

use nanoflash_backend::backend::{Backend, ChipInformation, Progress, ReadSink, Region, Segment};
use nanoflash_backend::error::{Error, ErrorClass};
use nanoflash_layout::manifest::{Protocol, ResetSequence};
use nanoflash_layout::transport::{DeviceFilter, UsbProvider};
use nanoflash_layout::transport::{Duration, TransportError};

use crate::descriptor::Functional;
use crate::layout::MemoryRegion;

/// The longest detach timeout that the host sends, in milliseconds. A device lists a larger one
/// sometimes, and the host does not need it: it resets the device at once.
const DETACH_LIMIT: u16 = 1000;
/// How long to wait for the device in the DFU mode after a detach.
const REAPPEAR_TIMEOUT: Duration = Duration::from_secs(10);
/// The time that the wait for the DFU device spends on one filter, when the board has more than
/// one.
const REOPEN_STEP: Duration = Duration::from_millis(500);
/// The address of the flash of an STM32 chip. A DfuSe device that lists no region here has its
/// flash somewhere else, and the manifest gives the address.
const DEFAULT_FLASH_ADDRESS: u64 = 0x0800_0000;

/// How to pick one alternate setting of the DFU interface. A DfuSe device has one for each
/// memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlternateSelector {
    /// The number of the alternate setting, `bAlternateSetting`.
    Setting(u8),
    /// A text that the name of the setting contains, without regard to case.
    Name(String),
}

/// How the DFU backend connects.
#[derive(Debug, Clone, Default)]
pub struct DfuOptions {
    /// The alternate setting to use. By default, the first setting that is a flash and holds
    /// `base_address` on a DfuSe device, and the first setting on a DFU 1.1 device.
    pub alternate: Option<AlternateSelector>,
    /// The chip that `connect` reports. DFU cannot tell the chip, so this is the name that the
    /// manifest gives; the default is `stm32` for DfuSe and `dfu` for DFU 1.1.
    pub expected_chip: Option<String>,
    /// The USB identities that the device shows in the DFU mode, waited for after a detach. By
    /// default, the vendor and the product of the application.
    pub bootloader_devices: Vec<DeviceFilter>,
    /// The address of the first byte of the flash, which is flash offset 0. The memory of a DfuSe
    /// device must start there. By default, 0x08000000, or the first region of the flash.
    pub base_address: Option<u64>,
}

/// The memory of a DfuSe device that the session writes.
#[derive(Debug, Clone)]
pub(crate) struct Memory {
    /// The region of the memory that holds the flash.
    pub region: MemoryRegion,
    /// The address of the first page that the host writes.
    pub writable_from: u64,
    /// The address after the last page of the first stretch that the host writes.
    pub writable_to: u64,
}

/// What `connect` found out, which the later commands need.
#[derive(Debug, Clone)]
pub(crate) struct Session {
    /// `bInterfaceNumber` of the DFU interface.
    pub interface: u8,
    /// The functional descriptor of the interface.
    pub functional: Functional,
    /// The memory, on a DfuSe device.
    pub memory: Option<Memory>,
    /// The pages that this session erased and did not write.
    pub blank: write::Blank,
    /// Whether `connect` detached an application: the device was not in the DFU mode before.
    pub detached: bool,
    /// Whether a download of a DFU 1.1 device ended in this session. Only then a device that is
    /// not manifestation tolerant and has `bitWillDetach` detaches by itself; before, it waits for
    /// a bus reset.
    pub downloaded: bool,
}

/// A connection to the DFU interface of a USB device.
///
/// A DfuSe device erases and writes pages at addresses of its memory. A DFU 1.1 device takes one
/// image and decides by itself where it goes. The flash offset 0 is `base_address` of a DfuSe
/// device and the start of the image of a DFU 1.1 device.
pub struct DfuBackend<'p, P: UsbProvider> {
    /// The open device; `None` while the device is away after a detach and did not reappear.
    device: Option<P::Device>,
    provider: &'p mut P,
    /// The reset sequence: `None` detaches the application if the device is not in the DFU mode.
    reset: Option<ResetSequence>,
    options: DfuOptions,
    /// Set by a successful `connect`.
    session: Option<Session>,
}

fn disconnected() -> Error {
    Error::from(TransportError::Disconnected)
}

/// An error that the input of the user causes, such as an image that does not fit a page.
fn input_error(message: String) -> Error {
    Error::Dfu {
        message,
        class: ErrorClass::Input,
    }
}

impl<'p, P: UsbProvider> DfuBackend<'p, P> {
    /// A backend over `device`, which `provider` can open again after a detach. With the reset
    /// `dfu-detach`, or without a reset, the backend detaches an application. With the reset
    /// `none`, it takes a device that is in the DFU mode already. The other reset sequences do
    /// not apply to DFU.
    pub fn new(
        device: P::Device,
        provider: &'p mut P,
        reset: Option<ResetSequence>,
        options: DfuOptions,
    ) -> Result<Self, Error> {
        match &reset {
            None | Some(ResetSequence::None | ResetSequence::DfuDetach) => {}
            Some(sequence) => {
                return Err(Error::UnsupportedReset {
                    protocol: Protocol::Dfu,
                    reset: sequence.name().into(),
                });
            }
        }
        Ok(DfuBackend {
            device: Some(device),
            provider,
            reset,
            options,
            session: None,
        })
    }

    /// Whether the last `connect` detached an application into the DFU mode. It is `false` for a
    /// device that was in the DFU mode already, and when the backend is not connected.
    pub fn detached_application(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.detached)
    }

    /// The device, or an error when it went away and did not come back.
    fn device(&mut self) -> Result<&mut P::Device, Error> {
        self.device.as_mut().ok_or_else(disconnected)
    }
    /// The session of the last successful `connect`.
    pub(super) fn session(&self) -> Result<&Session, Error> {
        self.session.as_ref().ok_or(Error::NotConnected {
            protocol: Protocol::Dfu,
        })
    }
}

/// Whether `text` holds `part`, without regard to the case of ASCII letters.
fn contains_ignoring_case(text: &str, part: &str) -> bool {
    text.to_ascii_lowercase()
        .contains(&part.to_ascii_lowercase())
}

impl<P: UsbProvider> Backend for DfuBackend<'_, P> {
    async fn connect(&mut self) -> Result<ChipInformation, Error> {
        // The trait has no progress sink for `connect`: the message that says the backend detaches
        // an application does not reach the user through the trait. The inherent `connect` takes
        // the sink, and the orchestration of `nanoflash-flash` does not use it yet.
        DfuBackend::connect(self, &mut ()).await
    }

    async fn erase(&mut self, region: Region, progress: &mut dyn Progress) -> Result<(), Error> {
        DfuBackend::erase(self, region, progress).await
    }

    async fn write(
        &mut self,
        segments: &[Segment<'_>],
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        DfuBackend::write(self, segments, progress).await
    }

    async fn verify(
        &mut self,
        segments: &[Segment<'_>],
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        DfuBackend::verify(self, segments, progress).await
    }

    async fn read(
        &mut self,
        region: Region,
        sink: &mut dyn ReadSink,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        DfuBackend::read(self, region, sink, progress).await
    }

    async fn reset_to_application(&mut self) -> Result<(), Error> {
        DfuBackend::reset_to_application(self).await
    }

    fn check_plan(
        &self,
        erase_all: Option<Region>,
        erases: &[Region],
        segments: &[Segment<'_>],
    ) -> Result<(), Error> {
        DfuBackend::check_plan(self, erase_all, erases, segments)
    }
}
