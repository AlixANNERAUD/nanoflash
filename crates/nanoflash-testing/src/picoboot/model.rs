// The behaviour follows the "USB PICOBOOT interface" section of the RP2350 datasheet (section
// 5.6) and the boot ROM sources of `pico-bootrom-rp2350` (`src/nsboot`) and of
// `pico-bootrom-rp2040` (`bootrom/usb_boot_device.c`, `bootrom/async_task.c`), which are a
// behaviour reference only: this file states facts, values and command sequences, and copies no
// code.

//! The model of a PICOBOOT device: its descriptors, the phases of a command, its flash and its
//! read-only memory.

use alloc::vec;
use alloc::vec::Vec;

use nanoflash_layout::transport::{
    ControlRequest, Recipient, RequestKind, TransportError, UsbIdentity, UsbInterface,
};

use super::{PicobootConfiguration, PicobootFault as Fault, PicobootOperation as Operation};

/// The address of the first byte of flash in the memory map.
const FLASH_BASE: u32 = 0x1000_0000;
/// The flash addresses from `FLASH_BASE` that the boot ROM of the RP2350 takes: 16 MiB for each
/// chip select.
const ADDRESSABLE_FLASH: u32 = 32 * 1024 * 1024;
/// The flash addresses that the boot ROM of the RP2040 takes: all those below its RAM.
const ADDRESSABLE_FLASH_RP2040: u32 = 0x1000_0000;
/// The flash that a command with an address of 24 bits reaches. The boot ROM of the RP2040 mixes
/// the higher bits into the command byte, so an erase or a write after it does not reach its
/// address. The simulator changes nothing there.
const COMMAND_ADDRESSES: u32 = 16 * 1024 * 1024;
/// The sector that `FLASH_ERASE` erases.
const SECTOR: u32 = 4096;
/// The page that `WRITE` programs and that a flash `READ` starts on.
const PAGE: u32 = 256;
/// The part of the read-only memory that a `READ` may reach.
const ROM_SIZE: u32 = 0x7e00;
/// The same part for the RP2040: the end of a `READ` must be below 8 KiB too.
const ROM_SIZE_RP2040: u32 = 0x1fff;
/// The size of a packet of the bulk endpoints.
const PACKET: u16 = 64;

/// The first word of every command.
const MAGIC: u32 = 0x431f_d10b;

// The commands.
const EXCLUSIVE_ACCESS: u8 = 0x01;
const REBOOT: u8 = 0x02;
const FLASH_ERASE: u8 = 0x03;
const READ: u8 = 0x84;
const WRITE: u8 = 0x05;
const EXIT_XIP: u8 = 0x06;
const ENTER_XIP: u8 = 0x07;
const REBOOT2: u8 = 0x0a;
const GET_INFO: u8 = 0x8b;

// The statuses.
const OK: u32 = 0;
const UNKNOWN_COMMAND: u32 = 1;
const INVALID_COMMAND_LENGTH: u32 = 2;
const INVALID_TRANSFER_LENGTH: u32 = 3;
const INVALID_ADDRESS: u32 = 4;
const BAD_ALIGNMENT: u32 = 5;
const NOT_PERMITTED: u32 = 10;
const INVALID_ARGUMENT: u32 = 11;
const BUFFER_TOO_SMALL: u32 = 12;

// The control requests of the interface.
const INTERFACE_RESET: u8 = 0x41;
const COMMAND_STATUS: u8 = 0x42;
const GET_DESCRIPTOR: u8 = 0x06;

/// The kinds of `GET_INFO` and the items of the kind `INFO_SYS`.
const INFO_SYS: u8 = 1;
const CHIP_INFO: u32 = 0x01;
const CRITICAL: u32 = 0x02;
const CPU_INFO: u32 = 0x04;
const FLASH_DEVICE_INFO: u32 = 0x08;
const BOOT_RANDOM: u32 = 0x10;
const BOOT_INFO: u32 = 0x40;

/// Where the host is in a command.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    /// The OUT endpoint waits for a command of 32 bytes.
    Command,
    /// The OUT endpoint takes the data of a `WRITE`.
    DataOut {
        address: u32,
        data: Vec<u8>,
        length: usize,
    },
    /// The IN endpoint sends the data of a command that reads.
    DataIn { data: Vec<u8> },
    /// The IN endpoint sends the empty packet that ends a command.
    AcknowledgeIn,
    /// The OUT endpoint waits for the empty packet that ends a command that read.
    AcknowledgeOut,
    /// The command never ends: the acknowledgement never comes.
    Stuck,
}

pub(super) struct Model {
    pub(super) configuration: PicobootConfiguration,
    /// Whether the device is on the bus in BOOTSEL mode.
    pub(super) on_bus: bool,
    /// Changes each time that the device leaves the bus. A handle of an older generation fails.
    pub(super) generation: u32,
    pub(super) flash: Vec<u8>,
    pub(super) operations: Vec<Operation>,
    pub(super) exclusive: u8,
    pub(super) application_started: bool,
    pub(super) now: u64,
    halted_in: bool,
    halted_out: bool,
    phase: Phase,
    /// A `REBOOT` or a `REBOOT2` waits for the host to read its end.
    reboot: bool,
    /// Whether the input of the flash is held low: the boot ROM aborts the flash when the host
    /// configures the device, and when `INTERFACE_RESET` ends a command in progress. `EXIT_XIP`
    /// and `GET_INFO` end the abort. An aborted flash reads as zeros, and an erase or a write
    /// changes nothing and ends well. The RP2040 still sends the commands to the chip without
    /// waiting for it, so that a part of the flash can change: the simulator changes nothing.
    aborted: bool,
    /// The status of the last command: token, status, command, in progress.
    status: (u32, u32, u8, bool),
    /// The commands that ended well, by command, for `Fault::FailAfter`.
    successes: Vec<(u8, u32)>,
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    let mut value = [0u8; 4];
    if let Some(source) = bytes.get(offset..offset + 4) {
        value.copy_from_slice(source);
    }
    u32::from_le_bytes(value)
}

fn timeout() -> TransportError {
    TransportError::Io {
        message: "timed out".into(),
    }
}

impl Model {
    pub(super) fn new(configuration: PicobootConfiguration) -> Model {
        let flash = vec![0xff; configuration.flash_size];
        Model {
            configuration,
            on_bus: true,
            generation: 0,
            flash,
            operations: Vec::new(),
            exclusive: 0,
            application_started: false,
            now: 0,
            halted_in: false,
            halted_out: false,
            phase: Phase::Command,
            reboot: false,
            aborted: true,
            status: (0, OK, 0, false),
            successes: Vec::new(),
        }
    }

    /// Whether the device is an RP2040: its boot ROM has the major version 1.
    fn is_rp2040(&self) -> bool {
        self.configuration.rom_version.0 == 1
    }

    /// The number of the PICOBOOT interface: 1 after the mass storage interface, else 0.
    pub(super) fn interface_number(&self) -> u8 {
        u8::from(self.configuration.mass_storage)
    }

    /// The interfaces that the device shows, as a provider sees them.
    pub(super) fn interfaces(&self) -> Vec<UsbInterface> {
        let mut interfaces = Vec::new();
        if self.configuration.mass_storage {
            interfaces.push(UsbInterface::new(0x08, 0x06, 0x50));
        }
        if self.configuration.picoboot {
            interfaces.push(UsbInterface::new(0xff, 0, 0));
        }
        interfaces
    }

    pub(super) fn identity(&self) -> Option<UsbIdentity> {
        self.on_bus.then(|| self.configuration.identity.clone())
    }

    #[rustfmt::skip]
    fn device_descriptor(&self) -> Vec<u8> {
        let [vendor_low, vendor_high] = self.configuration.identity.vendor.to_le_bytes();
        let [product_low, product_high] = self.configuration.identity.product.to_le_bytes();
        vec![
            18, 1, 0x10, 0x02, 0, 0, 0, 64, vendor_low, vendor_high, product_low, product_high,
            0, 1, 1, 2, 3, 1,
        ]
    }

    /// The configuration descriptor: each interface has one bulk endpoint of each direction.
    #[rustfmt::skip]
    fn configuration_descriptor(&self) -> Vec<u8> {
        let [packet_low, packet_high] = PACKET.to_le_bytes();
        let interface = |number: u8, class: u8, subclass: u8, protocol: u8, out: u8, into: u8| [
            9, 4, number, 0, 2, class, subclass, protocol, 0,
            7, 5, out, 2, packet_low, packet_high, 0,
            7, 5, into, 2, packet_low, packet_high, 0,
        ];
        let mut interfaces: Vec<[u8; 23]> = Vec::new();
        if self.configuration.mass_storage {
            interfaces.push(interface(0, 0x08, 0x06, 0x50, 0x02, 0x81));
        }
        if self.configuration.picoboot {
            interfaces.push(interface(self.interface_number(), 0xff, 0, 0, 0x03, 0x84));
        }
        let [total_low, total_high] = u16::try_from(9 + 23 * interfaces.len()).unwrap_or(0).to_le_bytes();
        let count = u8::try_from(interfaces.len()).unwrap_or(0);
        let mut descriptor = vec![9, 2, total_low, total_high, count, 1, 0, 0x80, 0x19];
        descriptor.extend(interfaces.iter().flatten());
        descriptor
    }

    fn is_picoboot_request(&self, request: &ControlRequest) -> bool {
        self.configuration.picoboot
            && request.kind == RequestKind::Vendor
            && request.recipient == Recipient::Interface
            && request.index == u16::from(self.interface_number())
    }

    pub(super) fn control_in(
        &mut self,
        request: ControlRequest,
        length: usize,
    ) -> Result<Vec<u8>, TransportError> {
        if request.kind == RequestKind::Standard
            && request.recipient == Recipient::Device
            && request.request == GET_DESCRIPTOR
        {
            let mut descriptor = match request.value {
                0x0100 => self.device_descriptor(),
                0x0200 => self.configuration_descriptor(),
                _ => return Err(TransportError::Stall),
            };
            descriptor.truncate(length);
            return Ok(descriptor);
        }
        if self.is_picoboot_request(&request) && request.request == COMMAND_STATUS && length == 16 {
            self.operations.push(Operation::CommandStatus);
            let (token, status, command, in_progress) = self.status;
            let mut answer = Vec::with_capacity(16);
            answer.extend_from_slice(&token.to_le_bytes());
            answer.extend_from_slice(&status.to_le_bytes());
            answer.extend_from_slice(&[command, u8::from(in_progress), 0, 0, 0, 0, 0, 0]);
            return Ok(answer);
        }
        Err(TransportError::Stall)
    }

    pub(super) fn control_out(
        &mut self,
        request: ControlRequest,
        data: &[u8],
    ) -> Result<(), TransportError> {
        if self.is_picoboot_request(&request)
            && request.request == INTERFACE_RESET
            && data.is_empty()
        {
            self.operations.push(Operation::InterfaceReset);
            self.halted_in = false;
            self.halted_out = false;
            self.phase = Phase::Command;
            self.aborted |= self.status.3;
            self.status = (0, OK, 0, false);
            self.exclusive = 0;
            return Ok(());
        }
        Err(TransportError::Stall)
    }

    pub(super) fn select(&mut self, interface: u8, alternate: u8) -> Result<(), TransportError> {
        let count = self.interfaces().len();
        if usize::from(interface) >= count || alternate != 0 {
            return Err(TransportError::Io {
                message: "the interface or its alternate setting does not exist".into(),
            });
        }
        self.operations.push(Operation::Select {
            interface,
            alternate,
        });
        Ok(())
    }

    pub(super) fn clear_halt(&mut self, endpoint: u8) -> Result<(), TransportError> {
        match endpoint {
            0x84 => self.halted_in = false,
            0x03 => self.halted_out = false,
            _ => return Err(TransportError::Stall),
        }
        self.operations.push(Operation::ClearHalt(endpoint));
        Ok(())
    }

    /// Takes a fault of `command` that fires now, if the configuration has one.
    fn take_fault(&mut self, wanted: impl Fn(&Fault) -> bool) -> Option<Fault> {
        let index = self.configuration.faults.iter().position(wanted)?;
        Some(self.configuration.faults.remove(index))
    }

    /// The commands `command` that ended well.
    fn done(&self, command: u8) -> u32 {
        self.successes
            .iter()
            .find(|(id, _)| *id == command)
            .map_or(0, |(_, count)| *count)
    }

    /// The pages that a `FLASH_ERASE` or a `WRITE` of `size` bytes changes before it stops, when
    /// it stops in the middle.
    fn interruption(&mut self, command: u8, size: u32) -> Option<u32> {
        self.take_fault(
            |fault| matches!(fault, Fault::Interrupted { command: id } if *id == command),
        )
        .map(|_| size / PAGE / 2)
    }

    /// The status that a `Fault::Fail` or a `Fault::FailAfter` of `command` gives now.
    fn injected_failure(&mut self, command: u8) -> Option<u32> {
        let done = self.done(command);
        match self.take_fault(|fault| match fault {
            Fault::Fail { command: id, .. } => *id == command,
            Fault::FailAfter {
                command: id,
                successes,
                ..
            } => *id == command && *successes == done,
            _ => false,
        })? {
            Fault::Fail { status, .. } | Fault::FailAfter { status, .. } => Some(status),
            _ => None,
        }
    }

    fn count_success(&mut self, command: u8) {
        match self.successes.iter_mut().find(|(id, _)| *id == command) {
            Some((_, count)) => *count = count.saturating_add(1),
            None => self.successes.push((command, 1)),
        }
    }

    /// Ends the command with an error: the status says why, and both endpoints halt.
    fn fail(&mut self, status: u32) -> TransportError {
        self.status.1 = status;
        self.status.3 = false;
        self.halted_in = true;
        self.halted_out = true;
        self.phase = Phase::Command;
        TransportError::Stall
    }

    /// Ends a command that the boot ROM refuses. The RP2040 does not tell it for a command without
    /// data: the command ends as if it were good, and does nothing.
    fn refuse(&mut self, status: u32) -> Result<(), TransportError> {
        if self.is_rp2040() && !matches!(self.status.2, READ | WRITE) {
            self.status.3 = false;
            self.phase = Phase::AcknowledgeIn;
            return Ok(());
        }
        Err(self.fail(status))
    }

    /// Ends the execution of a command that went well.
    fn succeed(&mut self, command: u8, next: Phase) {
        self.count_success(command);
        self.status.3 = matches!(next, Phase::DataIn { .. });
        if self
            .take_fault(
                |fault| matches!(fault, Fault::NoAcknowledgement { command: id } if *id == command),
            )
            .is_some()
        {
            self.status.3 = true;
            self.phase = Phase::Stuck;
            return;
        }
        self.phase = next;
    }

    pub(super) fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> Result<(), TransportError> {
        if endpoint != 0x03 || !self.configuration.picoboot {
            return Err(TransportError::Stall);
        }
        if self.halted_out {
            return Err(TransportError::Stall);
        }
        match core::mem::replace(&mut self.phase, Phase::Command) {
            Phase::Command => self.command(data),
            Phase::DataOut {
                address,
                data: mut received,
                length,
            } => {
                received.extend_from_slice(data);
                if received.len() > length {
                    return Err(self.fail(INVALID_TRANSFER_LENGTH));
                }
                if received.len() < length {
                    self.phase = Phase::DataOut {
                        address,
                        data: received,
                        length,
                    };
                    return Ok(());
                }
                self.write(address, &received)
            }
            Phase::AcknowledgeOut if data.is_empty() => Ok(()),
            Phase::AcknowledgeOut => Err(self.fail(INVALID_TRANSFER_LENGTH)),
            other => {
                // The OUT endpoint is not ready: the host waits until its timeout.
                self.phase = other;
                Err(timeout())
            }
        }
    }

    pub(super) fn bulk_in(
        &mut self,
        endpoint: u8,
        length: usize,
    ) -> Result<Vec<u8>, TransportError> {
        if endpoint != 0x84 || !self.configuration.picoboot {
            return Err(TransportError::Stall);
        }
        if self.halted_in {
            return Err(TransportError::Stall);
        }
        match core::mem::replace(&mut self.phase, Phase::Command) {
            Phase::DataIn { mut data } => {
                let command = self.status.2;
                if self
                    .take_fault(
                        |fault| matches!(fault, Fault::ShortData { command: id } if *id == command),
                    )
                    .is_some()
                {
                    data.truncate(data.len() / 2);
                    self.phase = Phase::Stuck;
                    return Ok(data);
                }
                let count = length.min(data.len());
                let rest = data.split_off(count);
                self.phase = if rest.is_empty() {
                    self.status.3 = false;
                    Phase::AcknowledgeOut
                } else {
                    Phase::DataIn { data: rest }
                };
                Ok(data)
            }
            Phase::AcknowledgeIn => {
                if self.reboot {
                    self.leave();
                    self.application_started = true;
                }
                Ok(Vec::new())
            }
            other => {
                // The IN endpoint has nothing to send: the host waits until its timeout.
                self.phase = other;
                Err(timeout())
            }
        }
    }

    pub(super) fn leave(&mut self) {
        self.on_bus = false;
        self.generation = self.generation.wrapping_add(1);
        self.phase = Phase::Command;
        self.reboot = false;
        self.aborted = true;
        self.halted_in = false;
        self.halted_out = false;
        self.status = (0, OK, 0, false);
        self.exclusive = 0;
    }

    /// Takes a command of 32 bytes, as the boot ROM checks it: the magic number, the command,
    /// the size of its arguments, then the length of its transfer.
    fn command(&mut self, packet: &[u8]) -> Result<(), TransportError> {
        if packet.len() != 32 || word(packet, 0) != MAGIC {
            // Not a command: the status keeps the last one.
            self.halted_in = true;
            self.halted_out = true;
            return Err(TransportError::Stall);
        }
        let token = word(packet, 4);
        let id = packet.get(8).copied().unwrap_or(0);
        let size = packet.get(9).copied().unwrap_or(0);
        let transfer = word(packet, 12);
        let arguments: [u32; 4] = core::array::from_fn(|index| word(packet, 16 + 4 * index));
        self.status = (token, UNKNOWN_COMMAND, id, false);
        let rp2040 = self.is_rp2040();
        let expected_size = match id {
            EXCLUSIVE_ACCESS => 1,
            FLASH_ERASE | READ | WRITE => 8,
            EXIT_XIP | ENTER_XIP => 0,
            REBOOT if rp2040 => 12,
            REBOOT2 | GET_INFO if !rp2040 => 16,
            _ => return Err(self.fail(UNKNOWN_COMMAND)),
        };
        if size != expected_size {
            return Err(self.fail(INVALID_COMMAND_LENGTH));
        }
        let expected_transfer = match id {
            READ | WRITE => Some(arguments[1]),
            GET_INFO => (transfer <= 256 && transfer.is_multiple_of(4)).then_some(transfer),
            _ => Some(0),
        };
        if expected_transfer != Some(transfer) {
            return Err(self.fail(INVALID_TRANSFER_LENGTH));
        }
        // `REBOOT` and `REBOOT2` are not tasks of the flash: they are never in progress.
        self.status = (token, OK, id, !matches!(id, REBOOT | REBOOT2));
        if matches!(id, EXIT_XIP | GET_INFO) {
            self.aborted = false;
        }
        self.operations.push(Operation::Command {
            id,
            arguments,
            transfer,
        });
        let done = self.done(id);
        if self
            .take_fault(|fault| matches!(fault, Fault::LeaveAfter { command, successes } if *command == id && *successes == done))
            .is_some()
        {
            self.leave();
            return Err(TransportError::Disconnected);
        }
        if let Some(status) = self.injected_failure(id) {
            return self.refuse(status);
        }
        match id {
            EXCLUSIVE_ACCESS => {
                self.exclusive = packet.get(16).copied().unwrap_or(0);
                self.succeed(id, Phase::AcknowledgeIn);
            }
            EXIT_XIP | ENTER_XIP => self.succeed(id, Phase::AcknowledgeIn),
            FLASH_ERASE => self.erase(arguments[0], arguments[1])?,
            READ => self.read(arguments[0], arguments[1])?,
            WRITE => {
                self.phase = Phase::DataOut {
                    address: arguments[0],
                    data: Vec::new(),
                    length: usize::try_from(transfer).unwrap_or(usize::MAX),
                };
                if transfer == 0 {
                    return self.write(arguments[0], &[]);
                }
            }
            REBOOT | REBOOT2 => {
                // Only the restarts that start the application from flash are simulated: `REBOOT`
                // at the address 0, and `REBOOT2` of the types `NORMAL` and `FLASH_UPDATE`.
                let starts = match id {
                    REBOOT => arguments[0] == 0,
                    _ => matches!(arguments[0] & 0x0f, 0 | 4),
                };
                if !starts {
                    return Err(self.fail(NOT_PERMITTED));
                }
                self.reboot = true;
                if self
                    .take_fault(|fault| matches!(fault, Fault::LeaveBeforeAcknowledgement))
                    .is_some()
                {
                    self.leave();
                    self.application_started = true;
                    return Ok(());
                }
                self.succeed(id, Phase::AcknowledgeIn);
            }
            _ => self.get_info(packet.get(16).copied().unwrap_or(0), arguments[1], transfer)?,
        }
        Ok(())
    }

    /// The flash offset of `address` when the `size` bytes from it are in the range that the boot
    /// ROM takes as flash addresses.
    fn flash_offset(&self, address: u32, size: u32) -> Option<u32> {
        let offset = address.checked_sub(FLASH_BASE)?;
        let end = offset.checked_add(size)?;
        let limit = if self.is_rp2040() {
            ADDRESSABLE_FLASH_RP2040
        } else {
            ADDRESSABLE_FLASH
        };
        (end <= limit).then_some(offset)
    }

    /// Whether the flash device information has the flash offset `offset`: bits 11 to 8 give the
    /// size of the first chip select, bits 15 to 12 the size of the second one, at 16 MiB. The
    /// size is 4 KiB shifted left by the value, and 0 means no device. The RP2040 has no such
    /// information and no such check.
    fn is_in_bounds(&self, offset: u32) -> bool {
        if self.is_rp2040() {
            return true;
        }
        let information = u32::from(self.configuration.flash_device_information);
        let size = |shift: u32| match (information >> shift) & 0x0f {
            0 => 0,
            value => 0x1000u32 << value,
        };
        match offset >> 24 {
            0 => offset < size(8),
            1 => offset & 0x00ff_ffff < size(12),
            _ => false,
        }
    }

    /// Whether an erase or a write at `offset` reaches its address.
    fn reaches(&self, offset: u32) -> bool {
        !self.is_rp2040() || offset < COMMAND_ADDRESSES
    }

    /// The page of flash at `offset`. The chip ignores the bits of an address above its size, so
    /// an offset after its end reaches the chip from its start again.
    fn page(&mut self, offset: u32) -> Option<&mut [u8]> {
        let start = (offset as usize).checked_rem(self.flash.len())?;
        self.flash.get_mut(start..start.checked_add(PAGE as usize)?)
    }

    /// Erases one sector after the other: the sectors before one that is out of bounds are erased.
    fn erase(&mut self, address: u32, size: u32) -> Result<(), TransportError> {
        if !address.is_multiple_of(SECTOR) || !size.is_multiple_of(SECTOR) {
            return self.refuse(BAD_ALIGNMENT);
        }
        let Some(start) = self.flash_offset(address, size) else {
            return self.refuse(INVALID_ADDRESS);
        };
        let stop = self.interruption(FLASH_ERASE, size);
        for (index, offset) in (0..).zip((start..start + size).step_by(PAGE as usize)) {
            if stop == Some(index) {
                self.phase = Phase::Stuck;
                return Ok(());
            }
            if !self.is_in_bounds(offset) {
                return Err(self.fail(NOT_PERMITTED));
            }
            if self.aborted || !self.reaches(offset) {
                continue;
            }
            if let Some(page) = self.page(offset) {
                page.fill(0xff);
            }
        }
        self.succeed(FLASH_ERASE, Phase::AcknowledgeIn);
        Ok(())
    }

    /// Programs one page after the other. The last page is filled with zeros to its end.
    fn write(&mut self, address: u32, data: &[u8]) -> Result<(), TransportError> {
        let size = u32::try_from(data.len()).unwrap_or(u32::MAX);
        let Some(start) = self.flash_offset(address, size) else {
            return Err(self.fail(INVALID_ADDRESS));
        };
        if !address.is_multiple_of(PAGE) {
            return Err(self.fail(BAD_ALIGNMENT));
        }
        let stop = self.interruption(WRITE, size);
        let offsets = (start..).step_by(PAGE as usize);
        for (index, (offset, bytes)) in (0..).zip(offsets.zip(data.chunks(PAGE as usize))) {
            if stop == Some(index) {
                self.phase = Phase::Stuck;
                return Ok(());
            }
            if !self.is_in_bounds(offset) {
                return Err(self.fail(NOT_PERMITTED));
            }
            if self.aborted || !self.reaches(offset) {
                continue;
            }
            for (index, byte) in self.page(offset).into_iter().flatten().enumerate() {
                // Programming only clears bits.
                *byte &= bytes.get(index).copied().unwrap_or(0);
            }
        }
        self.succeed(WRITE, Phase::AcknowledgeIn);
        Ok(())
    }

    fn read(&mut self, address: u32, size: u32) -> Result<(), TransportError> {
        let mut data = Vec::new();
        let rom_size = if self.is_rp2040() {
            ROM_SIZE_RP2040
        } else {
            ROM_SIZE
        };
        if let Some(start) = self.flash_offset(address, size) {
            if !address.is_multiple_of(PAGE) {
                return Err(self.fail(BAD_ALIGNMENT));
            }
            for offset in (start..start + size).step_by(PAGE as usize) {
                if !self.is_in_bounds(offset) {
                    return Err(self.fail(NOT_PERMITTED));
                }
                let aborted = self.aborted;
                let page = self.page(offset).into_iter().flatten();
                data.extend(page.map(|byte| if aborted { 0 } else { *byte }));
            }
            data.truncate(size as usize);
        } else if address.checked_add(size).is_some_and(|end| end <= rom_size) {
            let rom = self.rom();
            data.extend((address..address + size).map(|at| rom.get(at as usize).unwrap_or(&0)));
        } else {
            return Err(self.fail(INVALID_ADDRESS));
        }
        if data.is_empty() {
            self.succeed(READ, Phase::AcknowledgeOut);
        } else {
            self.succeed(READ, Phase::DataIn { data });
        }
        Ok(())
    }

    /// The start of the read-only memory: the vectors, then `Mu`, the major and the minor version.
    fn rom(&self) -> [u8; 0x14] {
        let mut rom = [0u8; 0x14];
        let (major, minor) = self.configuration.rom_version;
        rom[0x10..0x14].copy_from_slice(&[b'M', b'u', major, minor]);
        rom
    }

    fn get_info(&mut self, kind: u8, flags: u32, transfer: u32) -> Result<(), TransportError> {
        if kind != INFO_SYS {
            return Err(self.fail(INVALID_ARGUMENT));
        }
        let supported =
            flags & (CHIP_INFO | CRITICAL | CPU_INFO | FLASH_DEVICE_INFO | BOOT_RANDOM | BOOT_INFO);
        let mut words = vec![supported];
        if supported & CHIP_INFO != 0 {
            // RP2350-E23: the A2 boot ROM reads PACKAGE_SEL as zero.
            let package = if self.configuration.rom_version.1 <= 2 {
                0
            } else {
                self.configuration.package
            };
            let [low, high] = [
                self.configuration.chip_identifier as u32,
                (self.configuration.chip_identifier >> 32) as u32,
            ];
            words.extend_from_slice(&[package, low, high]);
        }
        if supported & CRITICAL != 0 {
            words.push(self.configuration.critical);
        }
        if supported & CPU_INFO != 0 {
            words.push(0);
        }
        if supported & FLASH_DEVICE_INFO != 0 {
            words.push(u32::from(self.configuration.flash_device_information));
        }
        if supported & BOOT_RANDOM != 0 {
            words.extend_from_slice(&[0; 4]);
        }
        if supported & BOOT_INFO != 0 {
            words.extend_from_slice(&[0; 4]);
        }
        let capacity = (transfer / 4) as usize;
        if words.len() + 1 > capacity {
            return Err(self.fail(BUFFER_TOO_SMALL));
        }
        let mut data = Vec::with_capacity(transfer as usize);
        data.extend_from_slice(&u32::try_from(words.len()).unwrap_or(0).to_le_bytes());
        for value in words {
            data.extend_from_slice(&value.to_le_bytes());
        }
        // A full transfer, padded with zeros.
        data.resize(transfer as usize, 0);
        self.succeed(GET_INFO, Phase::DataIn { data });
        Ok(())
    }
}
