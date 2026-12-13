// The state machine follows the USB-IF "Device Firmware Upgrade 1.1" specification (chapter 6).
// It is written from the specification and from observing the behaviour of dfu-util and dfu-core;
// no code is taken from any of them.

//! The model of a DFU device: its descriptors, its state machine and its memory.
//!
//! The model has a virtual clock. It starts at 0 and moves only when the host sleeps. A device
//! that writes a block is busy until the clock reaches the end of the write, so a host that asks
//! for the status too early gets "busy" again, as a real device does.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use nanoflash_layout::transport::{
    ControlRequest, Recipient, RequestKind, TransportError, UsbIdentity, UsbInterface,
};

use super::dfuse::{MAXIMUM_BLOCK, MINIMUM_BLOCK, is_command};
use super::{DfuConfiguration, Fault, MemoryMap, Operation};

// The DFU states.
pub(super) const APP_IDLE: u8 = 0;
pub(super) const APP_DETACH: u8 = 1;
pub(super) const IDLE: u8 = 2;
pub(super) const DOWNLOAD_SYNC: u8 = 3;
pub(super) const DOWNLOAD_BUSY: u8 = 4;
pub(super) const DOWNLOAD_IDLE: u8 = 5;
pub(super) const MANIFEST_SYNC: u8 = 6;
pub(super) const MANIFEST: u8 = 7;
pub(super) const MANIFEST_WAIT_RESET: u8 = 8;
pub(super) const UPLOAD_IDLE: u8 = 9;
pub(super) const ERROR: u8 = 10;

// The DFU statuses that the model reports.
pub(super) const OK: u8 = 0x00;
pub(super) const ERR_TARGET: u8 = 0x01;
pub(super) const ERR_WRITE: u8 = 0x03;
pub(super) const ERR_VERIFY: u8 = 0x07;
pub(super) const ERR_ADDRESS: u8 = 0x08;
pub(super) const ERR_VENDOR: u8 = 0x0b;
pub(super) const ERR_UNKNOWN: u8 = 0x0e;
pub(super) const ERR_STALLED_PACKET: u8 = 0x0f;

// The requests.
const DETACH: u8 = 0;
const DOWNLOAD: u8 = 1;
const UPLOAD: u8 = 2;
const GET_STATUS: u8 = 3;
const CLEAR_STATUS: u8 = 4;
const GET_STATE: u8 = 5;
const ABORT: u8 = 6;
const GET_DESCRIPTOR: u8 = 6;

/// How long a write of one block takes, in milliseconds.
const WRITE_MILLISECONDS: u64 = 5;
/// How long the manifestation takes, in milliseconds.
const MANIFEST_MILLISECONDS: u64 = 50;

/// What is on the bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Bus {
    /// The application, with its run-time DFU interface.
    Runtime,
    /// The DFU mode.
    Dfu,
    /// The application runs, and it has no DFU interface.
    Application,
    /// Nothing: the device is resetting, or it never comes back.
    Absent,
}

/// A block that the device has and has not written yet.
pub(super) struct Block {
    pub(super) data: Vec<u8>,
}

pub(super) struct Model {
    pub(super) configuration: DfuConfiguration,
    pub(super) bus: Bus,
    /// Counts the times that the device appeared on the bus. A handle of an older device fails.
    pub(super) generation: u32,
    /// The virtual clock, in milliseconds.
    pub(super) now: u64,
    pub(super) operations: Vec<Operation>,
    /// The memory of each alternate setting.
    pub(super) memories: Vec<Vec<u8>>,
    /// The address pointer of a DfuSe device.
    pub(super) pointer: u32,
    pub(super) application_started: bool,
    pub(super) alternate: u8,
    pub(super) state: u8,
    pub(super) status: u8,
    /// The status of the work that the device does while it is busy. The host sees it at the end.
    deferred: u8,
    pub(super) busy_until: u64,
    detach_deadline: Option<u64>,
    pub(super) pending: Option<Block>,
    /// A manifestation ended, and the new firmware waits for a bus reset to run.
    manifested: bool,
    pub(super) expected_block: u16,
    image: Vec<u8>,
    upload_offset: usize,
    pub(super) faults: Vec<Fault>,
}

fn word(value: u16) -> [u8; 2] {
    value.to_le_bytes()
}

impl Model {
    pub(super) fn new(configuration: DfuConfiguration) -> Model {
        let bus = if configuration.starts_in_runtime {
            Bus::Runtime
        } else {
            Bus::Dfu
        };
        let state = if configuration.starts_in_runtime {
            APP_IDLE
        } else {
            IDLE
        };
        let memories = configuration
            .alternates
            .iter()
            .map(|alternate| {
                let size = alternate
                    .memory
                    .as_ref()
                    .map_or(configuration.flash_size, MemoryMap::size);
                vec![0xff; size]
            })
            .collect();
        let faults = configuration.faults.clone();
        Model {
            configuration,
            bus,
            generation: 0,
            now: 0,
            operations: Vec::new(),
            memories,
            pointer: 0,
            application_started: false,
            alternate: 0,
            state,
            status: OK,
            deferred: OK,
            busy_until: 0,
            detach_deadline: None,
            pending: None,
            manifested: false,
            expected_block: 0,
            image: Vec::new(),
            upload_offset: 0,
            faults,
        }
    }

    pub(super) fn state(&self) -> u8 {
        self.state
    }

    pub(super) fn identity(&self) -> Option<UsbIdentity> {
        match self.bus {
            Bus::Runtime => Some(self.configuration.runtime_identity.clone()),
            Bus::Dfu => Some(self.configuration.dfu_identity.clone()),
            Bus::Application | Bus::Absent => None,
        }
    }

    /// The interfaces of the device on the bus.
    pub(super) fn interfaces(&self) -> Vec<UsbInterface> {
        match self.bus {
            Bus::Runtime => vec![UsbInterface::new(0xfe, 0x01, 0x01)],
            Bus::Dfu => vec![UsbInterface::new(0xfe, 0x01, 0x02)],
            Bus::Application | Bus::Absent => Vec::new(),
        }
    }

    pub(super) fn has_fault(&self, fault: &Fault) -> bool {
        self.faults.contains(fault)
    }

    /// Takes the stall fault of a request, so that the request stalls once.
    pub(super) fn take_stall(&mut self, request: u8) -> bool {
        let fault = Fault::Stall { request };
        match self.faults.iter().position(|known| *known == fault) {
            Some(position) => {
                self.faults.remove(position);
                true
            }
            None => false,
        }
    }

    pub(super) fn sleep(&mut self, milliseconds: u64) {
        self.now = self.now.saturating_add(milliseconds);
        self.tick();
    }

    /// A device that did not get its bus reset in time goes back to the application.
    fn tick(&mut self) {
        if let Some(deadline) = self.detach_deadline
            && self.now > deadline
        {
            self.detach_deadline = None;
            if self.state == APP_DETACH {
                self.state = APP_IDLE;
            }
        }
    }

    pub(super) fn appear(&mut self, bus: Bus) {
        self.bus = bus;
        self.generation = self.generation.wrapping_add(1);
        self.status = OK;
        self.pending = None;
        self.manifested = false;
        self.detach_deadline = None;
        self.state = match bus {
            Bus::Runtime => APP_IDLE,
            _ => IDLE,
        };
    }

    fn enter_dfu_mode(&mut self) {
        if self.has_fault(&Fault::NeverReappears) {
            self.appear(Bus::Absent);
        } else {
            self.appear(Bus::Dfu);
            self.alternate = 0;
        }
    }

    pub(super) fn start_application(&mut self) {
        self.application_started = true;
        self.appear(Bus::Application);
    }

    /// A reset of the device on the bus.
    pub(super) fn reset(&mut self) {
        self.operations.push(Operation::Reset);
        match (self.bus, self.state) {
            (Bus::Runtime, APP_DETACH) => self.enter_dfu_mode(),
            (Bus::Runtime, _) => self.appear(Bus::Runtime),
            (Bus::Dfu, MANIFEST_WAIT_RESET) => self.start_application(),
            // The device ends its manifestation before it handles the reset.
            (Bus::Dfu, MANIFEST) => {
                self.manifest();
                self.start_application();
            }
            // A device that stayed on the bus after the manifestation runs the new firmware.
            (Bus::Dfu, _) if self.manifested => self.start_application(),
            (Bus::Dfu, _) => self.appear(Bus::Dfu),
            (Bus::Application | Bus::Absent, _) => {}
        }
    }

    pub(super) fn stall(&mut self) -> TransportError {
        self.stall_with(ERR_STALLED_PACKET)
    }

    /// A stall that leaves the device in `dfuERROR` with this status.
    pub(super) fn stall_with(&mut self, status: u8) -> TransportError {
        if self.bus == Bus::Dfu {
            self.state = ERROR;
            self.status = status;
        }
        TransportError::Stall
    }

    /// The six bytes of an answer to `DFU_GETSTATUS`.
    pub(super) fn status_bytes(&self, poll: u64) -> Vec<u8> {
        let busy = matches!(self.state, DOWNLOAD_BUSY | MANIFEST);
        let poll = match self.faults.iter().find_map(|fault| match fault {
            Fault::PollTimeout(value) if busy => Some(u64::from(*value)),
            _ => None,
        }) {
            Some(value) => value,
            None => poll,
        };
        let poll = u32::try_from(poll.min(0x00ff_ffff))
            .unwrap_or(0x00ff_ffff)
            .to_le_bytes();
        let mut bytes = vec![self.status, poll[0], poll[1], poll[2], self.state, 0];
        if self.has_fault(&Fault::ShortStatus) {
            bytes.pop();
        }
        bytes
    }

    /// The configuration descriptor of the device on the bus.
    fn configuration_descriptor(&self) -> Vec<u8> {
        let (alternates, protocol) = match self.bus {
            Bus::Dfu => (self.configuration.alternates.len().max(1), 0x02),
            _ => (1, 0x01),
        };
        let mut bytes = vec![9, 2, 0, 0, 1, 1, 0, 0x80, 0x32];
        for alternate in 0..alternates {
            let name = match self.bus {
                // The string descriptors 4, 5, ... hold the names of the alternate settings.
                Bus::Dfu if !self.configuration.alternates.is_empty() => 4 + alternate,
                _ => 0,
            };
            bytes.extend([
                9,
                4,
                0,
                u8::try_from(alternate).unwrap_or(u8::MAX),
                0,
                0xfe,
                0x01,
                protocol,
                u8::try_from(name).unwrap_or(0),
            ]);
        }
        bytes.extend([9, 0x21, self.configuration.attributes]);
        bytes.extend(word(self.configuration.detach_timeout));
        bytes.extend(word(self.configuration.transfer_size));
        bytes.extend(word(self.configuration.version));
        let total = word(u16::try_from(bytes.len()).unwrap_or(u16::MAX));
        bytes[2] = total[0];
        bytes[3] = total[1];
        bytes
    }

    /// The string descriptor `index`, or `None` when the device has none.
    fn string_descriptor(&self, index: u8) -> Option<Vec<u8>> {
        let text: String = match index {
            0 => return Some(vec![4, 3, 0x09, 0x04]),
            _ if self.bus != Bus::Dfu => return None,
            _ => self
                .configuration
                .alternates
                .get(usize::from(index).checked_sub(4)?)?
                .name
                .clone(),
        };
        let mut bytes = vec![0, 3];
        for unit in text.encode_utf16() {
            bytes.extend(unit.to_le_bytes());
        }
        bytes[0] = u8::try_from(bytes.len()).ok()?;
        Some(bytes)
    }

    pub(super) fn control_in(
        &mut self,
        request: ControlRequest,
        length: usize,
    ) -> Result<Vec<u8>, TransportError> {
        self.tick();
        if matches!(self.bus, Bus::Application | Bus::Absent) {
            return Err(TransportError::Disconnected);
        }
        let mut answer = match (request.kind, request.recipient, request.request) {
            (RequestKind::Standard, Recipient::Device, GET_DESCRIPTOR) => {
                let [kind, index] = request.value.to_be_bytes();
                match kind {
                    2 if index == 0 => self.configuration_descriptor(),
                    3 => self.string_descriptor(index).ok_or(TransportError::Stall)?,
                    _ => return Err(TransportError::Stall),
                }
            }
            (RequestKind::Class, Recipient::Interface, code) if request.index == 0 => {
                if self.take_stall(code) {
                    return Err(self.stall());
                }
                match code {
                    GET_STATUS => self.get_status()?,
                    GET_STATE => vec![self.state],
                    UPLOAD => self.upload(request.value, length)?,
                    _ => return Err(self.stall()),
                }
            }
            _ => return Err(TransportError::Stall),
        };
        answer.truncate(length);
        Ok(answer)
    }

    pub(super) fn control_out(
        &mut self,
        request: ControlRequest,
        data: &[u8],
    ) -> Result<(), TransportError> {
        self.tick();
        if matches!(self.bus, Bus::Application | Bus::Absent) {
            return Err(TransportError::Disconnected);
        }
        let (RequestKind::Class, Recipient::Interface) = (request.kind, request.recipient) else {
            return Err(TransportError::Stall);
        };
        if request.index != 0 {
            return Err(TransportError::Stall);
        }
        if self.take_stall(request.request) {
            return Err(self.stall());
        }
        match request.request {
            DETACH => self.detach(request.value),
            DOWNLOAD => self.download(request.value, data),
            CLEAR_STATUS => self.clear_status(),
            ABORT => self.abort(),
            _ => Err(self.stall()),
        }
    }

    fn detach(&mut self, timeout: u16) -> Result<(), TransportError> {
        self.operations.push(Operation::Detach { timeout });
        if self.bus != Bus::Runtime {
            return Err(self.stall());
        }
        self.state = APP_DETACH;
        self.detach_deadline = Some(self.now.saturating_add(u64::from(timeout)));
        if self.configuration.attributes & 0x08 != 0 {
            // `bitWillDetach`: the device resets itself.
            self.enter_dfu_mode();
            if self.has_fault(&Fault::DetachDropsDevice) {
                return Err(TransportError::Disconnected);
            }
        }
        Ok(())
    }

    fn clear_status(&mut self) -> Result<(), TransportError> {
        self.operations.push(Operation::ClearStatus);
        if self.state != ERROR {
            return Err(self.stall());
        }
        self.state = IDLE;
        self.status = OK;
        Ok(())
    }

    fn abort(&mut self) -> Result<(), TransportError> {
        self.operations.push(Operation::Abort);
        match self.state {
            IDLE | DOWNLOAD_SYNC | DOWNLOAD_IDLE | MANIFEST_SYNC | UPLOAD_IDLE => {
                self.state = IDLE;
                self.status = OK;
                self.pending = None;
                self.expected_block = 0;
                self.image.clear();
                self.upload_offset = 0;
                Ok(())
            }
            _ => Err(self.stall()),
        }
    }

    fn download(&mut self, block: u16, data: &[u8]) -> Result<(), TransportError> {
        self.operations.push(Operation::Download {
            block,
            length: data.len(),
        });
        if self.bus != Bus::Dfu || self.configuration.attributes & 0x01 == 0 {
            return Err(self.stall());
        }
        match self.state {
            IDLE | DOWNLOAD_IDLE if !data.is_empty() => {
                if data.len() > usize::from(self.configuration.transfer_size) {
                    return Err(self.stall());
                }
                // A block of data of a DfuSe device has 2 to 2048 bytes. Block 0 has the commands,
                // and a command that the device does not know stalls, as does any block 1.
                if self.is_dfuse() {
                    let valid = if block >= 2 {
                        (MINIMUM_BLOCK..=MAXIMUM_BLOCK).contains(&data.len())
                    } else {
                        is_command(block, data)
                    };
                    if !valid {
                        return Err(self.stall());
                    }
                }
                self.pending = Some(Block {
                    data: data.to_vec(),
                });
                self.expected_block = block;
                self.state = DOWNLOAD_SYNC;
                Ok(())
            }
            // The leave command of DfuSe is accepted from `dfuIDLE`, as well as from an open
            // download.
            IDLE if self.is_dfuse() => {
                self.state = MANIFEST_SYNC;
                Ok(())
            }
            DOWNLOAD_IDLE => {
                self.state = MANIFEST_SYNC;
                Ok(())
            }
            _ => Err(self.stall()),
        }
    }

    fn upload(&mut self, block: u16, length: usize) -> Result<Vec<u8>, TransportError> {
        self.operations.push(Operation::Upload { block });
        if self.bus != Bus::Dfu || self.configuration.attributes & 0x02 == 0 {
            return Err(self.stall());
        }
        match self.state {
            IDLE | UPLOAD_IDLE if self.is_dfuse() => {
                let bytes = self.dfuse_upload(block, length)?;
                self.state = UPLOAD_IDLE;
                Ok(bytes)
            }
            IDLE | UPLOAD_IDLE => {
                if self.state == IDLE {
                    self.upload_offset = 0;
                }
                let flash = self.memories.first().map_or(&[][..], Vec::as_slice);
                let size = usize::from(self.configuration.transfer_size).min(length);
                let end = self.upload_offset.saturating_add(size).min(flash.len());
                let bytes = flash
                    .get(self.upload_offset..end)
                    .unwrap_or_default()
                    .to_vec();
                self.upload_offset = end;
                // A block shorter than the request ends the upload.
                self.state = if bytes.len() < length {
                    IDLE
                } else {
                    UPLOAD_IDLE
                };
                Ok(bytes)
            }
            _ => Err(self.stall()),
        }
    }

    /// The failure of a status request that a device shows after the manifestation, when a fault
    /// asks for it.
    fn silence(&self) -> Option<TransportError> {
        if self.has_fault(&Fault::SilentAfterManifestation) {
            Some(TransportError::Io {
                message: String::from("the request timed out"),
            })
        } else if self.has_fault(&Fault::StallAfterManifestation) {
            Some(TransportError::Stall)
        } else {
            None
        }
    }

    /// Takes one failure of an open while the device is in the DFU mode.
    pub(super) fn take_open_failure(&mut self) -> bool {
        if self.bus != Bus::Dfu {
            return false;
        }
        let Some(position) = self
            .faults
            .iter()
            .position(|fault| matches!(fault, Fault::OpenFails(_)))
        else {
            return false;
        };
        if let Some(Fault::OpenFails(count)) = self.faults.get_mut(position) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.faults.remove(position);
            }
        }
        true
    }

    /// Takes one stall of a status request while the device is busy.
    fn take_busy_stall(&mut self) -> bool {
        let Some(position) = self
            .faults
            .iter()
            .position(|fault| matches!(fault, Fault::StallStatusWhileBusy(_)))
        else {
            return false;
        };
        if let Some(Fault::StallStatusWhileBusy(count)) = self.faults.get_mut(position) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.faults.remove(position);
            }
        }
        true
    }

    fn get_status(&mut self) -> Result<Vec<u8>, TransportError> {
        self.operations.push(Operation::Status);
        if self.state == MANIFEST_WAIT_RESET
            && let Some(error) = self.silence()
        {
            return Err(error);
        }
        if matches!(self.state, MANIFEST_SYNC | MANIFEST)
            && !self.is_dfuse()
            && self.has_fault(&Fault::SilentInManifestation)
        {
            // The device enters `dfuMANIFEST` at the first request, and never answers in it.
            if self.state == MANIFEST_SYNC {
                self.state = MANIFEST;
                self.busy_until = self.now.saturating_add(MANIFEST_MILLISECONDS);
            }
            return Err(TransportError::Io {
                message: String::from("the request timed out"),
            });
        }
        match self.state {
            DOWNLOAD_SYNC => {
                let duration = self.write_pending();
                // The host learns the result when the device is not busy any more.
                self.deferred = core::mem::replace(&mut self.status, OK);
                if duration == 0 {
                    self.end_work();
                } else {
                    self.state = DOWNLOAD_BUSY;
                    self.busy_until = if self.has_fault(&Fault::StayBusy) {
                        u64::MAX
                    } else {
                        self.now.saturating_add(duration)
                    };
                }
                Ok(self.status_bytes(duration))
            }
            DOWNLOAD_BUSY => {
                if self.now < self.busy_until && self.take_busy_stall() {
                    return Err(TransportError::Stall);
                }
                if self.now >= self.busy_until {
                    self.end_work();
                    Ok(self.status_bytes(0))
                } else {
                    Ok(self.status_bytes(self.busy_until.saturating_sub(self.now)))
                }
            }
            MANIFEST_SYNC if self.is_dfuse() => self.leave(),
            MANIFEST_SYNC => {
                self.state = MANIFEST;
                self.busy_until = self.now.saturating_add(MANIFEST_MILLISECONDS);
                Ok(self.status_bytes(MANIFEST_MILLISECONDS))
            }
            MANIFEST => {
                if self.now < self.busy_until {
                    return Ok(self.status_bytes(self.busy_until.saturating_sub(self.now)));
                }
                self.manifest();
                if self.has_fault(&Fault::LeaveDuringManifestation) {
                    self.start_application();
                    return Err(TransportError::Disconnected);
                }
                if self.state == MANIFEST_WAIT_RESET
                    && let Some(error) = self.silence()
                {
                    return Err(error);
                }
                Ok(self.status_bytes(0))
            }
            _ => Ok(self.status_bytes(0)),
        }
    }

    /// The device ends its work: it is idle, or it reports the error of its work.
    fn end_work(&mut self) {
        self.status = core::mem::replace(&mut self.deferred, OK);
        self.state = if self.status == OK {
            DOWNLOAD_IDLE
        } else {
            ERROR
        };
    }

    /// Writes the pending block, and returns the time that it takes in milliseconds.
    fn write_pending(&mut self) -> u64 {
        let Some(block) = self.pending.take() else {
            return 0;
        };
        if self.is_dfuse() {
            return self.dfuse_execute(self.expected_block, &block.data);
        }
        // The blocks of a DFU 1.1 download are in order from 0.
        let expected =
            u16::try_from(self.image.len() / usize::from(self.configuration.transfer_size.max(1)))
                .ok();
        if Some(self.expected_block) != expected
            || self.image.len().saturating_add(block.data.len()) > self.memory_size()
        {
            self.status = ERR_ADDRESS;
        } else {
            self.image.extend(block.data);
        }
        WRITE_MILLISECONDS
    }

    /// The size of the memory of a DFU 1.1 device.
    fn memory_size(&self) -> usize {
        self.memories.first().map_or(0, Vec::len)
    }

    /// The device has all blocks: it writes the firmware.
    fn manifest(&mut self) {
        let length = self.image.len().min(self.memory_size());
        if let Some(flash) = self.memories.first_mut() {
            flash.fill(0xff);
            if let (Some(target), Some(source)) =
                (flash.get_mut(..length), self.image.get(..length))
            {
                target.copy_from_slice(source);
            }
        }
        self.image.clear();
        self.expected_block = 0;
        self.manifested = true;
        self.state = if self.configuration.attributes & 0x04 != 0 {
            IDLE
        } else {
            MANIFEST_WAIT_RESET
        };
    }
}
