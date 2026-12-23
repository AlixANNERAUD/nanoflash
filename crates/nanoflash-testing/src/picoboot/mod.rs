//! A PICOBOOT device in memory, to test a PICOBOOT engine without a board.
//!
//! PICOBOOT is the USB interface of the boot ROM of the RP2350 in BOOTSEL mode: a vendor
//! interface (class `ff`, subclass `00`, protocol `00`) with one bulk OUT and one bulk IN
//! endpoint. The host sends a command of 32 bytes on the OUT endpoint, then the data of
//! the command in its direction, then a packet without data in the other direction ends it. A
//! command that fails halts both endpoints, and the control request `GET_COMMAND_STATUS` gives the
//! reason. The control request `INTERFACE_RESET` clears the halts.
//!
//! The simulator is a [`UsbDevice`] and a [`UsbProvider`] over one model of a device. The model
//! has the descriptors (a mass storage interface first, as the boot ROM has it, then the PICOBOOT
//! interface with the endpoints `03` and `84`) and a flash in which a write only clears bits.
//!
//! The behaviour comes from the "USB PICOBOOT interface" section of the RP2350 datasheet and from
//! the boot ROM sources of `pico-bootrom-rp2350`; `picotool` is a reference for what a host sends.
//! No code of them is copied: the files of this module state facts, values and command sequences
//! only.

mod model;

use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

use nanoflash_layout::transport::{
    ControlRequest, Duration, TransportError, UsbDevice, UsbFilter, UsbIdentity, UsbProvider,
    check_bulk_length, check_control_length,
};

use model::Model;

/// What the device received.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PicobootOperation {
    /// `SET_INTERFACE`, as the host selects an interface.
    Select {
        /// The number of the interface.
        interface: u8,
        /// The alternate setting.
        alternate: u8,
    },
    /// `INTERFACE_RESET`.
    InterfaceReset,
    /// `GET_COMMAND_STATUS`.
    CommandStatus,
    /// `CLEAR_FEATURE(ENDPOINT_HALT)` of the endpoint with this address.
    ClearHalt(u8),
    /// A command that the device took: its magic number was right.
    Command {
        /// `bCmdId`.
        id: u8,
        /// The 16 bytes of its arguments, as four words.
        arguments: [u32; 4],
        /// `dTransferLength`.
        transfer: u32,
    },
}

/// What a simulated device is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PicobootConfiguration {
    pub(crate) identity: UsbIdentity,
    pub(crate) flash_size: usize,
    pub(crate) mass_storage: bool,
    pub(crate) picoboot: bool,
}

impl PicobootConfiguration {
    /// An RP2350 in BOOTSEL mode, as on the Raspberry Pi Pico 2, with 4 MiB of flash.
    pub fn rp2350() -> PicobootConfiguration {
        PicobootConfiguration {
            identity: UsbIdentity {
                vendor: 0x2e8a,
                product: 0x000f,
                serial_number: Some(String::from("E0C9125B0D9B")),
            },
            flash_size: 4 * 1024 * 1024,
            mass_storage: true,
            picoboot: true,
        }
    }

    /// Another size of flash, in bytes.
    pub fn with_flash_size(mut self, size: usize) -> PicobootConfiguration {
        self.flash_size = size;
        self
    }

    /// Another USB identity, as the OTP of a chip can set.
    pub fn with_identity(mut self, identity: UsbIdentity) -> PicobootConfiguration {
        self.identity = identity;
        self
    }

    /// No mass storage interface: the PICOBOOT interface is interface 0.
    pub fn without_mass_storage(mut self) -> PicobootConfiguration {
        self.mass_storage = false;
        self
    }

    /// No PICOBOOT interface, as the OTP of a chip can disable it.
    pub fn without_picoboot(mut self) -> PicobootConfiguration {
        self.picoboot = false;
        self
    }
}

/// A simulated PICOBOOT device. Clones share the device, so that a test can look at it after the
/// code that it tests had it.
#[derive(Clone)]
pub struct PicobootSimulator {
    model: Rc<RefCell<Model>>,
}

impl PicobootSimulator {
    /// A device of this configuration in BOOTSEL mode, with its flash erased.
    pub fn new(configuration: PicobootConfiguration) -> PicobootSimulator {
        PicobootSimulator {
            model: Rc::new(RefCell::new(Model::new(configuration))),
        }
    }

    /// A handle of the device.
    pub fn device(&self) -> PicobootDevice {
        PicobootDevice {
            model: Rc::clone(&self.model),
            identity: self.model.borrow().configuration.identity.clone(),
        }
    }

    /// The provider that opens the device.
    pub fn provider(&self) -> PicobootProvider {
        PicobootProvider {
            model: Rc::clone(&self.model),
        }
    }

    /// The flash, from its first byte.
    pub fn flash(&self) -> Vec<u8> {
        self.model.borrow().flash.clone()
    }

    /// Writes `data` into the flash at `offset`, as if the device held it already. It returns
    /// `false`, and changes nothing, when the range does not fit.
    pub fn load_flash(&self, offset: usize, data: &[u8]) -> bool {
        let mut model = self.model.borrow_mut();
        let target = offset
            .checked_add(data.len())
            .and_then(|end| model.flash.get_mut(offset..end));
        match target {
            Some(target) => {
                target.copy_from_slice(data);
                true
            }
            None => false,
        }
    }

    /// The requests and the commands that the device received, in order.
    pub fn operations(&self) -> Vec<PicobootOperation> {
        self.model.borrow().operations.clone()
    }

    /// The argument of the last `EXCLUSIVE_ACCESS`: 0 when the host has no exclusive access.
    pub fn exclusive_access(&self) -> u8 {
        self.model.borrow().exclusive
    }
}

/// One handle of a simulated PICOBOOT device.
pub struct PicobootDevice {
    model: Rc<RefCell<Model>>,
    identity: UsbIdentity,
}

/// Copies an answer of the device into the buffer of the host.
fn deliver(answer: &[u8], buffer: &mut [u8]) -> Result<usize, TransportError> {
    let destination = buffer
        .get_mut(..answer.len())
        .ok_or_else(|| TransportError::Io {
            message: "the device answered more than the request asked".to_string(),
        })?;
    destination.copy_from_slice(answer);
    Ok(answer.len())
}

impl UsbDevice for PicobootDevice {
    async fn control_in(
        &mut self,
        request: ControlRequest,
        buffer: &mut [u8],
        _timeout: Duration,
    ) -> Result<usize, TransportError> {
        check_control_length(buffer.len())?;
        let answer = self.model.borrow_mut().control_in(request, buffer.len())?;
        deliver(&answer, buffer)
    }

    async fn control_out(
        &mut self,
        request: ControlRequest,
        data: &[u8],
        _timeout: Duration,
    ) -> Result<(), TransportError> {
        check_control_length(data.len())?;
        self.model.borrow_mut().control_out(request, data)
    }

    async fn select_interface(
        &mut self,
        interface: u8,
        alternate: u8,
    ) -> Result<(), TransportError> {
        self.model.borrow_mut().select(interface, alternate)
    }

    async fn reset(&mut self) -> Result<(), TransportError> {
        Err(TransportError::Io {
            message: "the simulated PICOBOOT device has no bus reset".to_string(),
        })
    }

    async fn sleep(&mut self, _duration: Duration) {}

    fn identity(&self) -> UsbIdentity {
        self.identity.clone()
    }

    async fn bulk_out(
        &mut self,
        endpoint: u8,
        data: &[u8],
        _timeout: Duration,
    ) -> Result<(), TransportError> {
        check_bulk_length(data.len())?;
        self.model.borrow_mut().bulk_out(endpoint, data)
    }

    async fn bulk_in(
        &mut self,
        endpoint: u8,
        buffer: &mut [u8],
        _timeout: Duration,
    ) -> Result<usize, TransportError> {
        check_bulk_length(buffer.len())?;
        let answer = self.model.borrow_mut().bulk_in(endpoint, buffer.len())?;
        deliver(&answer, buffer)
    }

    async fn clear_halt(&mut self, endpoint: u8) -> Result<(), TransportError> {
        self.model.borrow_mut().clear_halt(endpoint)
    }
}

/// The provider of a simulated PICOBOOT device: it opens the device when the filter selects it.
pub struct PicobootProvider {
    model: Rc<RefCell<Model>>,
}

impl UsbProvider for PicobootProvider {
    type Device = PicobootDevice;

    async fn open(
        &mut self,
        filter: &UsbFilter,
        _timeout: Duration,
    ) -> Result<PicobootDevice, TransportError> {
        let model = self.model.borrow();
        let identity = model.configuration.identity.clone();
        if !filter.matches(&identity, &model.interfaces()) {
            return Err(TransportError::NotFound {
                filter: filter.to_string(),
            });
        }
        Ok(PicobootDevice {
            model: Rc::clone(&self.model),
            identity,
        })
    }
}

#[cfg(test)]
mod tests;
