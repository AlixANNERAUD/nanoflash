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
//!
//! The behaviour comes from the USB Device Class Specification for Firmware Upgrade, version 1.1,
//! and from the ST application note AN3156 (the DfuSe commands, the address of a block, the status
//! codes). The behaviour of `dfu-util` and of `dfu-core` is a reference for what a host sends. No
//! code of dfu-util, dfu-core or of ST is copied: the file states facts, values and command
//! sequences only.

mod dfuse;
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
    /// The next status requests of this number stall while the device is busy, and the device
    /// stays in its busy state, not in `dfuERROR`. The STM32L4 does so while it erases.
    StallStatusWhileBusy(u32),
    /// A device that is not manifestation tolerant answers the status requests while it
    /// manifests, and when the manifestation ends it does not answer any more: the request that
    /// would show `dfuMANIFEST-WAIT-RESET`, and every later one, time out.
    SilentAfterManifestation,
    /// Like `SilentAfterManifestation`, and the request stalls.
    StallAfterManifestation,
    /// A device that is not manifestation tolerant does not answer from the first status request
    /// after the empty block: it enters `dfuMANIFEST` and every status request times out. A bus
    /// reset ends the manifestation and starts the firmware.
    SilentInManifestation,
    /// The next opens of a device by the provider fail with an error that is not `NotFound`, as
    /// when a device has appeared and the host has no permission for it yet. It counts the opens
    /// while the device is in the DFU mode.
    OpenFails(u32),
    /// The device computes the address of a block from `wTransferSize`, not from the length of the
    /// request: `pointer + (block - 2) * wTransferSize`. AN3156 says the length of the request, and
    /// a host that numbers a short last block after the full ones (`dfu-core`) works only with a
    /// device of this kind. It applies to a DfuSe device.
    AddressByTransferSize,
    /// The page that holds this address is write protected. The device answers that it erased it
    /// and wrote it, with no error, and changes nothing. The flash chips of the STM32 do this.
    WriteProtected(u32),
    /// The device resets while it takes `DFU_DETACH`, and the request fails with `Disconnected`.
    /// A device with `bitWillDetach` does this.
    DetachDropsDevice,
    /// Another device is on the bus in the DFU mode: while the simulated device runs its
    /// application, the provider opens that device for a filter that matches the DFU mode.
    OtherDeviceInDfuMode,
    /// The next operation of this kind ends with this status code, such as `0x07` for `errVERIFY`.
    /// The fault fires once. It applies to a DfuSe device.
    Fail {
        /// The operation that fails.
        target: Target,
        /// `bStatus`.
        status: u8,
    },
    /// Like `Fail`, after `successes` operations of this kind ended well. It fires once.
    FailAfter {
        /// The operation that fails.
        target: Target,
        /// The number of operations of this kind that end well first.
        successes: u32,
        /// `bStatus`.
        status: u8,
    },
    /// The device is protected against reads: it stalls an upload and reports `errVENDOR`, and the
    /// status of an erase and of a write is `errVENDOR`. The read unprotect command removes the
    /// protection and erases the memories. It applies to a DfuSe device.
    ReadProtected,
    /// The status request after the leave command is answered before the device resets. Without
    /// the fault, it fails, because the device left.
    AnswerBeforeLeaving,
}

/// An operation of a DfuSe device that a [`Fault`] can fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Target {
    /// The set address pointer command.
    SetPointer,
    /// The erase of a page.
    Erase,
    /// The write of a block.
    Write,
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
    /// The DfuSe command get commands.
    GetCommands,
    /// The DfuSe command set address pointer.
    SetPointer(u32),
    /// The DfuSe command erase of the page that holds this address.
    Erase(u32),
    /// The DfuSe command erase without an address: it erases every page. A flasher never sends it.
    MassErase,
    /// The DfuSe command read unprotect: it erases every memory. A flasher never sends it.
    ReadUnprotect,
    /// The write of a block of a DfuSe device, at this address.
    Write {
        /// The address of the first byte.
        address: u32,
        /// The number of bytes.
        length: usize,
    },
    /// The leave command of a DfuSe device: the device resets and jumps to this address.
    Leave {
        /// The address pointer.
        address: u32,
    },
}

/// A run of pages of a memory of a DfuSe device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageRun {
    /// The number of pages.
    pub count: u32,
    /// The size of a page in bytes.
    pub size: u32,
    /// The bit field: 1 readable, 2 erasable, 4 writable. The value 7 is the letter `g`.
    pub attributes: u8,
}

/// A memory of a DfuSe device: an address and runs of pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryMap {
    /// The address of the first page.
    pub address: u32,
    /// The runs of pages.
    pub runs: Vec<PageRun>,
}

impl MemoryMap {
    /// The size of the memory in bytes.
    pub fn size(&self) -> usize {
        self.runs.iter().fold(0usize, |size, run| {
            let bytes = usize::try_from(u64::from(run.count) * u64::from(run.size)).unwrap_or(0);
            size.saturating_add(bytes)
        })
    }

    /// The memory layout string that a device gives to this memory, such as
    /// `@Internal Flash  /0x08000000/04*016Kg,01*064Kg,03*128Kg`.
    pub fn layout_string(&self, name: &str) -> String {
        let runs: Vec<String> = self
            .runs
            .iter()
            .map(|run| {
                let letter = char::from(b'a'.saturating_add(run.attributes).saturating_sub(1));
                if run.size % 1024 == 0 {
                    alloc::format!("{:02}*{:03}K{letter}", run.count, run.size / 1024)
                } else {
                    alloc::format!("{:02}*{:03} {letter}", run.count, run.size)
                }
            })
            .collect();
        alloc::format!("@{name}  /0x{:08X}/{}", self.address, runs.join(","))
    }
}

/// An alternate setting: its name, which is the memory layout string of a DfuSe device, and its
/// memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlternateSetting {
    /// The string that the device gives as the name of the setting.
    pub name: String,
    /// The memory. A device without a memory map has the plain memory of the configuration
    /// (`flash_size`), which a DFU 1.1 download replaces.
    pub memory: Option<MemoryMap>,
}

impl AlternateSetting {
    /// A setting with this name and no memory map.
    pub fn named(name: &str) -> AlternateSetting {
        AlternateSetting {
            name: name.to_string(),
            memory: None,
        }
    }

    /// A setting for a memory: its name is the layout string that the memory gives.
    pub fn for_memory(name: &str, memory: MemoryMap) -> AlternateSetting {
        AlternateSetting {
            name: memory.layout_string(name),
            memory: Some(memory),
        }
    }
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
    pub alternates: Vec<AlternateSetting>,
    /// The size of the memory in bytes, for an alternate setting without a memory map.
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
            alternates: alloc::vec![AlternateSetting::named("Firmware")],
            flash_size: 16 * 1024,
            reset_supported: true,
            faults: Vec::new(),
        }
    }

    /// The system bootloader of an STM32F411 in the DFU mode: DfuSe with four memories, blocks of
    /// 2048 bytes and `bitWillDetach`. The identity is that of the bootloader, `0483:df11`.
    pub fn stm32f411() -> DfuConfiguration {
        let run = |count, size, attributes| PageRun {
            count,
            size,
            attributes,
        };
        let memory = |address, runs| MemoryMap { address, runs };
        let flash = memory(
            0x0800_0000,
            alloc::vec![
                run(4, 16 * 1024, 7),
                run(1, 64 * 1024, 7),
                run(3, 128 * 1024, 7)
            ],
        );
        let mut configuration = DfuConfiguration::dfu_1_1();
        configuration.runtime_identity = UsbIdentity {
            vendor: 0x0483,
            product: 0x5740,
            serial_number: Some("377A35643238".to_string()),
        };
        configuration.dfu_identity = UsbIdentity {
            vendor: 0x0483,
            product: 0xdf11,
            serial_number: Some("377A35643238".to_string()),
        };
        configuration.attributes = 0x0b;
        configuration.detach_timeout = 255;
        configuration.transfer_size = 2048;
        configuration.version = 0x011a;
        configuration.alternates = alloc::vec![
            AlternateSetting::for_memory("Internal Flash", flash),
            AlternateSetting::for_memory(
                "Option Bytes",
                memory(0x1fff_c000, alloc::vec![run(1, 16, 5)])
            ),
            AlternateSetting::for_memory(
                "OTP Memory",
                memory(0x1fff_7800, alloc::vec![run(1, 512, 5), run(1, 16, 5)])
            ),
            AlternateSetting::for_memory(
                "Device Feature",
                memory(0xffff_0000, alloc::vec![run(1, 4, 5)])
            ),
        ];
        configuration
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

    /// The memory of the first alternate setting: the flash.
    pub fn flash(&self) -> Vec<u8> {
        self.memory(0)
    }

    /// The memory of an alternate setting. It is empty when the device has no such setting.
    pub fn memory(&self, alternate: u8) -> Vec<u8> {
        self.model
            .borrow()
            .memories
            .get(usize::from(alternate))
            .cloned()
            .unwrap_or_default()
    }

    /// Writes `data` into the memory of an alternate setting at `offset`, as if the device held
    /// it already. It returns `false`, and changes nothing, when the setting does not exist or
    /// the range does not fit.
    pub fn load_memory(&self, alternate: u8, offset: usize, data: &[u8]) -> bool {
        let mut model = self.model.borrow_mut();
        let target = model
            .memories
            .get_mut(usize::from(alternate))
            .and_then(|memory| memory.get_mut(offset..offset.checked_add(data.len())?));
        match target {
            Some(target) => {
                target.copy_from_slice(data);
                true
            }
            None => false,
        }
    }

    /// The address pointer of a DfuSe device.
    pub fn pointer(&self) -> u32 {
        self.model.borrow().pointer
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
        if self.model.borrow_mut().take_open_failure() {
            return Err(TransportError::Io {
                message: "permission denied".to_string(),
            });
        }
        let model = self.model.borrow();
        if model.bus == Bus::Runtime && model.has_fault(&Fault::OtherDeviceInDfuMode) {
            // The other device: a filter for the DFU mode finds it, and the handle is not usable.
            let identity = model.configuration.dfu_identity.clone();
            let interfaces = [nanoflash_layout::transport::UsbInterface::new(
                0xfe, 0x01, 0x02,
            )];
            if filter.matches(&identity, &interfaces) {
                return Ok(SimulatedDevice {
                    model: Rc::clone(&self.model),
                    generation: model.generation.wrapping_add(1),
                    identity,
                });
            }
        }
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
