//! A PICOBOOT device in memory, to test a PICOBOOT engine without a board.
//!
//! PICOBOOT is the USB interface of the boot ROM of the RP2040 and of the RP2350 in BOOTSEL
//! mode: a vendor interface (class `ff`, subclass `00`, protocol `00`) with one bulk OUT and one
//! bulk IN endpoint. The host sends a command of 32 bytes on the OUT endpoint, then the data of
//! the command in its direction, then a packet without data in the other direction ends it. A
//! command that fails halts both endpoints, and the control request `GET_COMMAND_STATUS` gives the
//! reason. The control request `INTERFACE_RESET` clears the halts.
//!
//! The simulator is a [`UsbDevice`] and a [`UsbProvider`] over one model of a device. The model
//! has the descriptors (a mass storage interface first, as the boot ROM has it, then the PICOBOOT
//! interface with the endpoints `03` and `84`), a flash in which a write only clears bits, and the
//! start of the read-only memory, which tells the chip. A `REBOOT` (RP2040) or a `REBOOT2`
//! (RP2350) to the application makes the device leave the bus once the host reads the end of the
//! command: a handle of the device fails with `Disconnected` after that.
//!
//! The boot ROM aborts the flash when the host configures the device, and when an
//! `INTERFACE_RESET` ends a command in progress. `EXIT_XIP` and `GET_INFO` end the abort. Until
//! then a read of the flash gives zeros, and an erase or a write changes nothing and ends well:
//! the simulator does the same.
//!
//! The boot ROM does not know the size of the flash chip. On the RP2350, it takes the addresses
//! that the flash device information (`FLASH_DEVINFO`) has, 16 MiB by default, and refuses the
//! others with `PICOBOOT_NOT_PERMITTED`. An address after the end of the chip wraps to its start.
//!
//! The boot ROM of the RP2040 has the major version 1. It has `REBOOT`, and it does not have
//! `GET_INFO` and `REBOOT2`. It does not tell that it refused a command without data, such as an
//! erase: the command ends as if it were good. It takes the addresses after 16 MiB, but it mixes
//! the higher bits into the command byte of the flash chip, so an erase or a write does not reach
//! its address: the chip gets another command, or a write at a lower address. The simulator
//! changes nothing there.
//!
//! The simulator halts both endpoints after a `READ` or a `WRITE` that fails, and the
//! boot ROM of the RP2040 halts the endpoint of the data only.
//!
//! [`PicobootFault`] lists the failures of a real device: a command that ends with an error
//! status, an end of command that never comes, an erase or a write that stops in the middle, a
//! short transfer, a device that leaves the bus before the end of its restart or in the middle of
//! a session.
//!
//! The behaviour comes from the "USB PICOBOOT interface" section of the RP2350 datasheet and from
//! the boot ROM sources of `pico-bootrom-rp2350` and `pico-bootrom-rp2040`; `picotool` is a
//! reference for what a host sends.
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

/// A failure that the simulated device shows.
///
/// A command is named by its identifier `bCmdId`: `0x01` is `EXCLUSIVE_ACCESS`, `0x02` `REBOOT`
/// (RP2040 only), `0x03` `FLASH_ERASE`, `0x84` `READ`, `0x05` `WRITE`, `0x06` `EXIT_XIP`, `0x07`
/// `ENTER_XIP`, `0x0a` `REBOOT2` and `0x8b` `GET_INFO` (RP2350 only). The simulator does not have
/// the other commands.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PicobootFault {
    /// The next command with this identifier ends with this status: the device halts both
    /// endpoints, and the host sees a stall. 4 is `PICOBOOT_INVALID_ADDRESS`, 8 is
    /// `PICOBOOT_UNKNOWN_ERROR`, 10 is `PICOBOOT_NOT_PERMITTED`. On an RP2040, a command without
    /// data (all except `READ` and `WRITE`) ends as if it were good and is not done, but
    /// `EXIT_XIP` still ends the abort of the flash.
    Fail {
        /// `bCmdId`.
        command: u8,
        /// `dStatusCode`.
        status: u32,
    },
    /// Like `Fail`, after this number of commands with this identifier ended well.
    FailAfter {
        /// `bCmdId`.
        command: u8,
        /// The commands that end well first.
        successes: u32,
        /// `dStatusCode`.
        status: u32,
    },
    /// The next command with this identifier does its work and never ends: the packet that ends
    /// it never comes, and the status says that the command is in progress until
    /// `INTERFACE_RESET`.
    NoAcknowledgement {
        /// `bCmdId`.
        command: u8,
    },
    /// The next `FLASH_ERASE` or `WRITE`, by its identifier, changes the first half of its pages
    /// and stops there. The status says that it is in progress until `INTERFACE_RESET`.
    Interrupted {
        /// `bCmdId`.
        command: u8,
    },
    /// The device sends the first half of the data of the next command with this identifier that
    /// reads (`READ` or `GET_INFO`), in one transfer, and stops there. The status says that the
    /// command is in progress until `INTERFACE_RESET`.
    ShortData {
        /// `bCmdId`.
        command: u8,
    },
    /// The device leaves the bus when it takes a `REBOOT` or a `REBOOT2`, before the host reads
    /// the end of the command.
    LeaveBeforeAcknowledgement,
    /// The device leaves the bus when it takes the command that comes after `successes` commands
    /// with this identifier: the user unplugged it.
    LeaveAfter {
        /// `bCmdId`.
        command: u8,
        /// The commands that end well first.
        successes: u32,
    },
}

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

/// The flash device information that the boot ROM uses when the OTP does not set one: 16 MiB on
/// the first chip select, whatever the size of the chip is, and nothing on the second one.
const DEFAULT_FLASH_DEVICE_INFORMATION: u16 = 0x0c00;

/// What a simulated device is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PicobootConfiguration {
    pub(crate) identity: UsbIdentity,
    /// The major and the minor version of the boot ROM, as the bytes `0x12` and `0x13` of the
    /// read-only memory say them.
    pub(crate) rom_version: (u8, u8),
    /// `PACKAGE_SEL`: 1 is the QFN60 package (RP2350A), 0 the QFN80 package (RP2350B).
    pub(crate) package: u32,
    pub(crate) chip_identifier: u64,
    pub(crate) critical: u32,
    pub(crate) flash_size: usize,
    /// `FLASH_DEVINFO`: it bounds the flash that the boot ROM reads, erases and writes.
    pub(crate) flash_device_information: u16,
    pub(crate) mass_storage: bool,
    pub(crate) picoboot: bool,
    pub(crate) faults: Vec<PicobootFault>,
}

impl PicobootConfiguration {
    /// An RP2350A of revision A2 (boot ROM 2.2) in BOOTSEL mode, as on the Raspberry Pi Pico 2,
    /// with 4 MiB of flash. The boot ROM of the A2 says `PACKAGE_SEL` 0 (erratum RP2350-E23).
    pub fn rp2350() -> PicobootConfiguration {
        PicobootConfiguration {
            identity: UsbIdentity {
                vendor: 0x2e8a,
                product: 0x000f,
                serial_number: Some(String::from("E0C9125B0D9B")),
            },
            rom_version: (2, 2),
            package: 1,
            chip_identifier: 0x5aa5_c3d2_0004_0927,
            critical: 0,
            flash_size: 4 * 1024 * 1024,
            flash_device_information: DEFAULT_FLASH_DEVICE_INFORMATION,
            mass_storage: true,
            picoboot: true,
            faults: Vec::new(),
        }
    }

    /// An RP2040 of revision B2 (boot ROM 1.3) in BOOTSEL mode, as on the Raspberry Pi Pico, with
    /// 2 MiB of flash. Its boot ROM makes the serial number from its own version, 12 digits: two
    /// chips of one revision have the same one. The chip identifier, the critical flags and the
    /// flash device information do not apply to it.
    pub fn rp2040() -> PicobootConfiguration {
        PicobootConfiguration {
            identity: UsbIdentity {
                vendor: 0x2e8a,
                product: 0x0003,
                serial_number: Some(String::from("E0C9125B0D9B")),
            },
            rom_version: (1, 3),
            package: 0,
            chip_identifier: 0,
            critical: 0,
            flash_size: 2 * 1024 * 1024,
            flash_device_information: DEFAULT_FLASH_DEVICE_INFORMATION,
            mass_storage: true,
            picoboot: true,
            faults: Vec::new(),
        }
    }

    /// Another version of the boot ROM: for the RP2350, the minor version 2 is the revision A2,
    /// 3 is A3 and 4 is A4.
    pub fn with_rom_version(mut self, major: u8, minor: u8) -> PicobootConfiguration {
        self.rom_version = (major, minor);
        self
    }

    /// Another flash device information, as the row `FLASH_DEVINFO` of the OTP gives it: bits 11
    /// to 8 are the size of the first chip select (4 KiB shifted left by the value, 0 for none),
    /// bits 15 to 12 the size of the second one.
    pub fn with_flash_device_information(mut self, information: u16) -> PicobootConfiguration {
        self.flash_device_information = information;
        self
    }

    /// Another size of the flash chip, in bytes, a power of two. It does not change the flash
    /// device information.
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

    /// Adds a failure.
    pub fn with_fault(mut self, fault: PicobootFault) -> PicobootConfiguration {
        self.faults.push(fault);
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
    /// A device of this configuration, on the bus in BOOTSEL mode, with its flash erased.
    pub fn new(configuration: PicobootConfiguration) -> PicobootSimulator {
        PicobootSimulator {
            model: Rc::new(RefCell::new(Model::new(configuration))),
        }
    }

    /// A handle of the device. When the device is not on the bus, every call of the handle fails
    /// with `Disconnected`.
    pub fn device(&self) -> PicobootDevice {
        let model = self.model.borrow();
        PicobootDevice {
            model: Rc::clone(&self.model),
            generation: model.generation,
            identity: model.configuration.identity.clone(),
        }
    }

    /// The provider that opens the device when it is on the bus.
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

    /// Whether the application started: a `REBOOT` or a `REBOOT2` ended the BOOTSEL mode.
    pub fn application_started(&self) -> bool {
        self.model.borrow().application_started
    }

    /// Whether the device is on the bus in BOOTSEL mode.
    pub fn is_on_bus(&self) -> bool {
        self.model.borrow().on_bus
    }

    /// The argument of the last `EXCLUSIVE_ACCESS`: 0 when the host has no exclusive access.
    pub fn exclusive_access(&self) -> u8 {
        self.model.borrow().exclusive
    }

    /// Whether a file that the user copies to the BOOTSEL drive reaches the flash: the exclusive
    /// access of a host stops the writes of the drive until the host gives it back or resets the
    /// interface.
    pub fn drive_is_writable(&self) -> bool {
        let model = self.model.borrow();
        model.on_bus && model.configuration.mass_storage && model.exclusive == 0
    }

    /// Puts the device on the bus in BOOTSEL mode again, as a new device with its flash, as when
    /// a user holds BOOTSEL and plugs the board again.
    pub fn enter_bootsel(&self) {
        let mut model = self.model.borrow_mut();
        model.leave();
        model.on_bus = true;
        model.application_started = false;
    }

    /// The time that the host slept, from the clock of the device.
    pub fn elapsed(&self) -> Duration {
        Duration::from_millis(self.model.borrow().now)
    }
}

/// One handle of a simulated PICOBOOT device.
pub struct PicobootDevice {
    model: Rc<RefCell<Model>>,
    generation: u32,
    identity: UsbIdentity,
}

impl PicobootDevice {
    /// The model, when this handle is the one of the device on the bus.
    fn current(&self) -> Result<core::cell::RefMut<'_, Model>, TransportError> {
        let model = self.model.borrow_mut();
        if model.on_bus && model.generation == self.generation {
            Ok(model)
        } else {
            Err(TransportError::Disconnected)
        }
    }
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
        let answer = self.current()?.control_in(request, buffer.len())?;
        deliver(&answer, buffer)
    }

    async fn control_out(
        &mut self,
        request: ControlRequest,
        data: &[u8],
        _timeout: Duration,
    ) -> Result<(), TransportError> {
        check_control_length(data.len())?;
        self.current()?.control_out(request, data)
    }

    async fn select_interface(
        &mut self,
        interface: u8,
        alternate: u8,
    ) -> Result<(), TransportError> {
        self.current()?.select(interface, alternate)
    }

    async fn reset(&mut self) -> Result<(), TransportError> {
        Err(TransportError::Io {
            message: "the simulated PICOBOOT device has no bus reset".to_string(),
        })
    }

    async fn sleep(&mut self, duration: Duration) {
        let milliseconds = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
        let mut model = self.model.borrow_mut();
        model.now = model.now.saturating_add(milliseconds);
    }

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
        self.current()?.bulk_out(endpoint, data)
    }

    async fn bulk_in(
        &mut self,
        endpoint: u8,
        buffer: &mut [u8],
        _timeout: Duration,
    ) -> Result<usize, TransportError> {
        check_bulk_length(buffer.len())?;
        let answer = self.current()?.bulk_in(endpoint, buffer.len())?;
        deliver(&answer, buffer)
    }

    async fn clear_halt(&mut self, endpoint: u8) -> Result<(), TransportError> {
        self.current()?.clear_halt(endpoint)
    }
}

/// The provider of a simulated PICOBOOT device: it opens the device when it is on the bus and the
/// filter selects it.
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
        match model.identity() {
            Some(identity) if filter.matches(&identity, &model.interfaces()) => {
                Ok(PicobootDevice {
                    model: Rc::clone(&self.model),
                    generation: model.generation,
                    identity,
                })
            }
            _ => Err(TransportError::NotFound {
                filter: filter.to_string(),
            }),
        }
    }
}

#[cfg(test)]
mod tests;
