//! A FLIP v1 device in memory, to test an AVR USB bridge engine without a board.
//!
//! The default configuration, [`FlipConfiguration::atmega16u2`], models the Arduino DFU
//! bootloader of an ATmega16U2, as captured on a Mega 2560 Rev3: device class `00/00/00`, USB
//! version `0x0110`, product string index `1`, interface `fe/01/02`, and reads and writes before
//! the first chip erase are allowed. String descriptor `0` answers the language list and higher
//! indexes stall. [`FlipConfiguration::atmega16u2_atmel`] models the Atmel bootloader of doc7618:
//! device class `fe/01/00`, USB version `0x0100`, no product string, interface `fe/01/00`, and
//! protection from the start, so display commands and write frames stall until a chip erase.
//!
//! The device has one interface and no bulk endpoints. `DFU_DNLOAD` carries FLIP commands and
//! write frames, `DFU_UPLOAD` reads a displayed range, and `DFU_GETSTATUS` reports the state and
//! busy poll timeout. `04 03 01 00 00` (start application by LJMP to 0) only prepares the
//! start; the following empty `DFU_DNLOAD` starts it and takes the device off the bus, as doc7618
//! section 4.10 says. The 3-byte watchdog reset `04 03 00` returned the tested board to DFU mode.
//!
//! Stricter than a real Arduino board: a refused class request sets `dfuERROR` with
//! `errSTALLEDPKT`, a page write only clears bits instead of erasing the page, an odd length
//! stalls, the 3-byte start command `04 03 00` stalls, and an erase reports `errNOTDONE` and
//! `dfuDNBUSY` for 10 ms. The Atmel bootloader requires an error state for a refused request; the
//! 10 ms busy period is an assumption that no board was checked for, kept to exercise the bounded
//! waits.
//!
//! An Arduino configuration allows reads before an erase unless [`FlipFault::ReadBlocked`] is
//! set. A device that leaves the bus on the start command is [`FlipFault::LeaveOnStart`], and
//! [`FlipFault::StartStalls`] makes the empty download after the start command stall while the
//! device stays in DFU mode.
mod model;
use alloc::rc::Rc;
use alloc::string::ToString;
use alloc::vec::Vec;
use core::cell::RefCell;
use model::Model;
use nanoflash_layout::transport::{
    ControlRequest, Duration, TransportError, UsbDevice, UsbFilter, UsbIdentity, UsbProvider,
    check_control_length,
};
/// An operation that a [`FlipFault`] can fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FlipTarget {
    /// The chip erase command, `Id_write_command` with argument `0xFF`.
    Erase,
    /// A page write frame.
    Write,
}
/// A failure that the simulated device shows.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FlipFault {
    /// The next class request with this `bRequest` stalls once: `1` is `DFU_DNLOAD` (display or
    /// write), `2` `DFU_UPLOAD`, `3` `DFU_GETSTATUS`, `4` `DFU_CLRSTATUS` and `6` `DFU_ABORT`.
    Stall { request: u8 },
    /// The next operation of `target` enters `dfuERROR` with this `bStatus` and changes nothing.
    Fail { target: FlipTarget, status: u8 },
    /// The device starts protected: display commands, uploads and write frames stall until a chip
    /// erase clears the protection.
    ReadBlocked,
    /// The device leaves the bus on the start-application command, before the empty download
    /// that starts the application.
    LeaveOnStart,
    /// The empty download after the start-application command stalls and the device stays in
    /// DFU mode.
    StartStalls,
    /// The device stays busy after a chip erase: status requests always report dfuDNBUSY.
    StayBusy,
    /// The next upload of the page that holds `offset` returns that byte inverted.
    Mismatch { offset: u32 },
}
/// A request or command that the simulated device received.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FlipOperation {
    /// `SET_INTERFACE` by the host.
    Select { interface: u8, alternate: u8 },
    /// `DFU_GETSTATUS`.
    Status,
    /// `DFU_CLRSTATUS`.
    ClearStatus,
    /// `DFU_ABORT`.
    Abort,
    /// `DFU_DNLOAD` with the block number and the bytes.
    Download { block: u16, data: Vec<u8> },
    /// `DFU_UPLOAD` with the block number and the requested length.
    Upload { block: u16, length: usize },
}
/// What a simulated device is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlipConfiguration {
    pub(crate) identity: UsbIdentity,
    pub(crate) flash_size: usize,
    pub(crate) application_size: usize,
    pub(crate) usb_version: u16,
    pub(crate) device_class: [u8; 3],
    pub(crate) product_string: u8,
    pub(crate) protocol: u8,
    pub(crate) protected: bool,
    pub(crate) faults: Vec<FlipFault>,
}
impl FlipConfiguration {
    /// The Arduino DFU bootloader of an ATmega16U2, the default: identity `03EB:2FEF`, 16 KiB of
    /// flash, 12 KiB of application from 0 and a 4 KiB bootloader from `0x3000`. The interface
    /// protocol is `02`, and reads and writes are allowed before an erase.
    pub fn atmega16u2() -> FlipConfiguration {
        FlipConfiguration {
            identity: UsbIdentity {
                vendor: 0x03eb,
                product: 0x2fef,
                serial_number: None,
            },
            flash_size: 16 * 1024,
            application_size: 12 * 1024,
            usb_version: 0x0110,
            device_class: [0x00, 0x00, 0x00],
            product_string: 1,
            protocol: 0x02,
            protected: false,
            faults: Vec::new(),
        }
    }
    /// The Atmel bootloader of an ATmega16U2, from doc7618: identity `03EB:2FEF`, the same flash
    /// and regions, device class `fe/01/00`, USB version `0x0100`, no product string, interface
    /// protocol `00`, and protection on from the start. Display commands and write frames stall
    /// until the first chip erase.
    pub fn atmega16u2_atmel() -> FlipConfiguration {
        let mut configuration = FlipConfiguration::atmega16u2();
        configuration.usb_version = 0x0100;
        configuration.device_class = [0xfe, 0x01, 0x00];
        configuration.product_string = 0;
        configuration.protocol = 0x00;
        configuration.protected = true;
        configuration
    }
    /// Adds a failure.
    pub fn with_fault(mut self, fault: FlipFault) -> FlipConfiguration {
        self.faults.push(fault);
        self
    }
}
/// A simulated FLIP device. Clones share the device.
#[derive(Clone)]
pub struct FlipSimulator {
    model: Rc<RefCell<Model>>,
}
impl FlipSimulator {
    /// A device of this configuration, on the bus in DFU mode, with its flash erased.
    pub fn new(configuration: FlipConfiguration) -> FlipSimulator {
        FlipSimulator {
            model: Rc::new(RefCell::new(Model::new(configuration))),
        }
    }
    /// A handle of the device. When the device is off the bus, every call fails with
    /// `Disconnected`.
    pub fn device(&self) -> FlipDevice {
        let model = self.model.borrow();
        FlipDevice {
            model: Rc::clone(&self.model),
            generation: model.generation,
            identity: model.configuration.identity.clone(),
        }
    }
    /// The provider that opens the device when it is on the bus.
    pub fn provider(&self) -> FlipProvider {
        FlipProvider {
            model: Rc::clone(&self.model),
        }
    }
    /// The flash, from its first byte.
    pub fn flash(&self) -> Vec<u8> {
        self.model.borrow().flash.clone()
    }
    /// Writes `data` into the flash at `offset`; returns `false`, changing nothing, when the
    /// range does not fit.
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
    /// The requests and commands that the device received, in order.
    pub fn operations(&self) -> Vec<FlipOperation> {
        self.model.borrow().operations.clone()
    }
    /// Whether the start-application command ended DFU mode.
    pub fn application_started(&self) -> bool {
        self.model.borrow().application_started
    }
    /// Whether the device is on the bus in DFU mode.
    pub fn is_on_bus(&self) -> bool {
        self.model.borrow().on_bus
    }
    /// Puts the device on the bus in DFU mode again, as a new device with its flash.
    pub fn enter_dfu_mode(&self) {
        self.model.borrow_mut().enter_dfu_mode();
    }
    /// The time that the host slept, from the clock of the device.
    pub fn elapsed(&self) -> Duration {
        Duration::from_millis(self.model.borrow().now)
    }
}
/// One handle of a simulated FLIP device.
pub struct FlipDevice {
    model: Rc<RefCell<Model>>,
    generation: u32,
    identity: UsbIdentity,
}
impl FlipDevice {
    fn current(&self) -> Result<core::cell::RefMut<'_, Model>, TransportError> {
        let model = self.model.borrow_mut();
        if model.on_bus && model.generation == self.generation {
            Ok(model)
        } else {
            Err(TransportError::Disconnected)
        }
    }
}
fn deliver(answer: &[u8], buffer: &mut [u8]) -> Result<usize, TransportError> {
    let destination = buffer
        .get_mut(..answer.len())
        .ok_or_else(|| TransportError::Io {
            message: "the device answered more than the request asked".to_string(),
        })?;
    destination.copy_from_slice(answer);
    Ok(answer.len())
}
impl UsbDevice for FlipDevice {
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
            message: "the simulated FLIP device has no bus reset".to_string(),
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
}
/// The provider of a simulated FLIP device.
pub struct FlipProvider {
    model: Rc<RefCell<Model>>,
}
impl UsbProvider for FlipProvider {
    type Device = FlipDevice;
    async fn open(
        &mut self,
        filter: &UsbFilter,
        _timeout: Duration,
    ) -> Result<FlipDevice, TransportError> {
        let model = self.model.borrow();
        let interfaces = model.interfaces();
        match model.identity() {
            Some(identity) if filter.matches(&identity, &interfaces) => Ok(FlipDevice {
                model: Rc::clone(&self.model),
                generation: model.generation,
                identity,
            }),
            _ => Err(TransportError::NotFound {
                filter: filter.to_string(),
            }),
        }
    }
}
#[cfg(test)]
mod tests;
