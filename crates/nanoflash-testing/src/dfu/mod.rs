//! A USB DFU device in memory, to test a DFU engine without a board.
//!
//! The simulator is a [`UsbDevice`] and a [`UsbProvider`] over one model of a device. The model
//! has the descriptors, the state machine of DFU 1.1, a memory, and a virtual clock that moves
//! when the host sleeps. A device that writes is busy until the clock reaches the end of the
//! write.
//!
//! The device appears on the bus as the application (with a DFU run-time interface) or in the DFU
//! mode. A detach or a bus reset makes it appear again. A handle of the device that went away
//! fails with `Disconnected`, and the provider opens the device that is on the bus now.
//!
//! [`Fault`] lists the failures that a real device shows: stalls, a device that stays busy, the
//! largest poll timeout, a device that leaves during the manifestation.

mod model;

use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

use nanoflash_layout::transport::{
    ControlRequest, Duration, TransportError, UsbDevice, UsbFilter, UsbIdentity, UsbProvider,
    check_control_length,
};

use model::{Bus, Model};

/// A failure that the simulated device shows.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Fault {
    /// The next request with this code stalls once. The code is `bRequest`: 1 is `DFU_DNLOAD`,
    /// 2 is `DFU_UPLOAD`, 3 is `DFU_GETSTATUS`.
    Stall {
        /// `bRequest`.
        request: u8,
    },
    /// The device never ends a write: its status is busy for ever.
    StayBusy,
    /// Every busy answer says this poll timeout, in milliseconds. The device still ends its work
    /// at the time that it needs. The largest value that the 24-bit field holds is 16777215.
    PollTimeout(u32),
    /// The device leaves the bus when the manifestation ends, and the status request fails.
    LeaveDuringManifestation,
    /// The answer to `DFU_GETSTATUS` has 5 bytes.
    ShortStatus,
    /// The DFU device does not appear after a detach request or a bus reset.
    NeverReappears,
}

/// A request that the simulated device received, for the assertions of a test.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Operation {
    /// `DFU_DETACH`.
    Detach {
        /// `wValue`: the time in milliseconds that the device waits for a bus reset.
        timeout: u16,
    },
    /// `DFU_DNLOAD`.
    Download {
        /// The block number.
        block: u16,
        /// The number of bytes.
        length: usize,
    },
    /// `DFU_UPLOAD`.
    Upload {
        /// The block number.
        block: u16,
    },
    /// `DFU_GETSTATUS`.
    Status,
    /// `DFU_CLRSTATUS`.
    ClearStatus,
    /// `DFU_ABORT`.
    Abort,
    /// The selection of an alternate setting.
    Select {
        /// The interface number.
        interface: u8,
        /// The alternate setting.
        alternate: u8,
    },
    /// A reset on the bus.
    Reset,
}

/// What the simulated device is.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct DfuConfiguration {
    /// The identity of the application, with its run-time interface.
    pub runtime_identity: UsbIdentity,
    /// The identity of the device in the DFU mode.
    pub dfu_identity: UsbIdentity,
    /// Whether the device starts as the application. Otherwise it starts in the DFU mode.
    pub starts_in_runtime: bool,
    /// `bmAttributes` of the functional descriptor: bit 0 `bitCanDnload`, bit 1 `bitCanUpload`,
    /// bit 2 `bitManifestationTolerant`, bit 3 `bitWillDetach`.
    pub attributes: u8,
    /// `wDetachTimeOut`.
    pub detach_timeout: u16,
    /// `wTransferSize`: the size of a block.
    pub transfer_size: u16,
    /// `bcdDFUVersion`.
    pub version: u16,
    /// The names of the alternate settings. The device has one setting without a name when the
    /// list is empty.
    pub alternates: Vec<String>,
    /// The size of the memory in bytes.
    pub flash_size: usize,
    /// Whether a bus reset works. A host on Windows cannot reset a device.
    pub reset_supported: bool,
    /// The failures that the device shows.
    pub faults: Vec<Fault>,
}

impl DfuConfiguration {
    /// A plain DFU 1.1 device: it takes a download and an upload, it is manifestation tolerant,
    /// it has a memory of 16 KiB and blocks of 64 bytes, and it has no `bitWillDetach`.
    pub fn dfu_1_1() -> DfuConfiguration {
        DfuConfiguration {
            runtime_identity: UsbIdentity {
                vendor: 0x1209,
                product: 0x0001,
                serial_number: Some("SIM0001".to_string()),
            },
            dfu_identity: UsbIdentity {
                vendor: 0x1209,
                product: 0x0002,
                serial_number: Some("SIM0001".to_string()),
            },
            starts_in_runtime: false,
            attributes: 0x07,
            detach_timeout: 1000,
            transfer_size: 64,
            version: 0x0110,
            alternates: alloc::vec!["Firmware".to_string()],
            flash_size: 16 * 1024,
            reset_supported: true,
            faults: Vec::new(),
        }
    }

    /// The device starts as the application.
    #[must_use]
    pub fn in_runtime_mode(mut self) -> DfuConfiguration {
        self.starts_in_runtime = true;
        self
    }

    /// Sets `bmAttributes`.
    #[must_use]
    pub fn with_attributes(mut self, attributes: u8) -> DfuConfiguration {
        self.attributes = attributes;
        self
    }

    /// Sets `wTransferSize`.
    #[must_use]
    pub fn with_transfer_size(mut self, transfer_size: u16) -> DfuConfiguration {
        self.transfer_size = transfer_size;
        self
    }

    /// The device shows this failure.
    #[must_use]
    pub fn with_fault(mut self, fault: Fault) -> DfuConfiguration {
        self.faults.push(fault);
        self
    }

    /// A bus reset fails, as it does on Windows.
    #[must_use]
    pub fn without_reset(mut self) -> DfuConfiguration {
        self.reset_supported = false;
        self
    }
}

/// A simulated DFU device. Clones share the device, so that a test can look at it after the code
/// that it tests had it.
#[derive(Clone)]
pub struct DfuSimulator {
    model: Rc<RefCell<Model>>,
}

impl DfuSimulator {
    /// A device of this configuration, on the bus.
    pub fn new(configuration: DfuConfiguration) -> DfuSimulator {
        DfuSimulator {
            model: Rc::new(RefCell::new(Model::new(configuration))),
        }
    }

    /// A handle of the device that is on the bus now. When nothing is on the bus, every call of
    /// the handle fails with `Disconnected`.
    pub fn device(&self) -> SimulatedDevice {
        let model = self.model.borrow();
        let identity = model
            .identity()
            .unwrap_or_else(|| model.configuration.dfu_identity.clone());
        SimulatedDevice {
            model: Rc::clone(&self.model),
            generation: model.generation,
            identity,
        }
    }

    /// The provider that opens the device that is on the bus.
    pub fn provider(&self) -> SimulatedProvider {
        SimulatedProvider {
            model: Rc::clone(&self.model),
        }
    }

    /// The memory of the device.
    pub fn flash(&self) -> Vec<u8> {
        self.model.borrow().flash.clone()
    }

    /// The requests that the device received, in order.
    pub fn operations(&self) -> Vec<Operation> {
        self.model.borrow().operations.clone()
    }

    /// Whether the application started: a bus reset or the leave command ended the DFU mode.
    pub fn application_started(&self) -> bool {
        self.model.borrow().application_started
    }

    /// Whether the device is on the bus in the DFU mode.
    pub fn is_in_dfu_mode(&self) -> bool {
        self.model.borrow().bus == Bus::Dfu
    }

    /// The state of the DFU state machine, as `bState` of `DFU_GETSTATUS` says it.
    pub fn state(&self) -> u8 {
        self.model.borrow().state()
    }

    /// The time that the host slept, from the clock of the device.
    pub fn elapsed(&self) -> Duration {
        Duration::from_millis(self.model.borrow().now)
    }
}

/// One handle of a simulated device.
pub struct SimulatedDevice {
    model: Rc<RefCell<Model>>,
    generation: u32,
    identity: UsbIdentity,
}

impl SimulatedDevice {
    /// The model, when this handle is the one of the device on the bus.
    fn current(&self) -> Result<core::cell::RefMut<'_, Model>, TransportError> {
        let model = self.model.borrow_mut();
        if model.generation == self.generation {
            Ok(model)
        } else {
            Err(TransportError::Disconnected)
        }
    }
}

impl UsbDevice for SimulatedDevice {
    async fn control_in(
        &mut self,
        request: ControlRequest,
        buffer: &mut [u8],
        _timeout: Duration,
    ) -> Result<usize, TransportError> {
        check_control_length(buffer.len())?;
        let answer = self.current()?.control_in(request, buffer.len())?;
        let destination = buffer
            .get_mut(..answer.len())
            .ok_or_else(|| TransportError::Io {
                message: "the device answered more than the request asked".to_string(),
            })?;
        destination.copy_from_slice(&answer);
        Ok(answer.len())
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
        let mut model = self.current()?;
        let settings = match model.bus {
            Bus::Dfu => model.configuration.alternates.len().max(1),
            _ => 1,
        };
        if interface != 0 || usize::from(alternate) >= settings {
            return Err(TransportError::Io {
                message: "the interface or its alternate setting does not exist".to_string(),
            });
        }
        model.operations.push(Operation::Select {
            interface,
            alternate,
        });
        model.alternate = alternate;
        Ok(())
    }

    async fn reset(&mut self) -> Result<(), TransportError> {
        let mut model = self.current()?;
        if !model.configuration.reset_supported {
            return Err(TransportError::Io {
                message: "a reset on the bus is not supported".to_string(),
            });
        }
        model.reset();
        Ok(())
    }

    async fn sleep(&mut self, duration: Duration) {
        let milliseconds = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
        self.model.borrow_mut().sleep(milliseconds);
    }

    fn identity(&self) -> UsbIdentity {
        self.identity.clone()
    }
}

/// The provider of a simulated device: it opens the device that is on the bus when the filter
/// selects it.
pub struct SimulatedProvider {
    model: Rc<RefCell<Model>>,
}

impl UsbProvider for SimulatedProvider {
    type Device = SimulatedDevice;

    async fn open(
        &mut self,
        filter: &UsbFilter,
        _timeout: Duration,
    ) -> Result<SimulatedDevice, TransportError> {
        let model = self.model.borrow();
        match model.identity() {
            Some(identity) if filter.matches(&identity, &model.interfaces()) => {
                Ok(SimulatedDevice {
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
