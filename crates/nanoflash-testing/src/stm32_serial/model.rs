//! The bootloader and the flash of the simulated chip.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use nanoflash_layout::transport::{Duration, Signals};

use super::{Stm32SerialConfiguration, Stm32SerialFault, Stm32SerialOperation};

const ACK: u8 = 0x79;
const NACK: u8 = 0x1f;
const SYNC: u8 = 0x7f;
const GET: u8 = 0x00;
const GET_ID: u8 = 0x02;
const READ: u8 = 0x11;
const GO: u8 = 0x21;
const WRITE: u8 = 0x31;
const ERASE: u8 = 0x43;
const EXTENDED_ERASE: u8 = 0x44;
/// The address of the flash in the memory map.
const FLASH_BASE: u32 = 0x0800_0000;
/// The milliseconds that the erase of a page takes for each KiB, and at most.
const ERASE_PER_KIB: u64 = 20;
const LONGEST_ERASE: u64 = 1000;

/// What the bootloader waits for.
enum State {
    /// The application runs, or the chip is held in reset.
    Away,
    /// The first `7f` after a reset.
    Sync,
    /// The first byte of a command.
    Command,
    /// The complement of this command.
    Complement(u8),
    /// The four bytes of an address and their checksum, for this command.
    Address(u8, Vec<u8>),
    /// The length of a read at this address, less one, and its complement.
    ReadLength(u32, Vec<u8>),
    /// The length of a write at this address, less one, its data and its checksum.
    WriteData(u32, Vec<u8>),
    /// The pages of `Erase`.
    ErasePages(Vec<u8>),
    /// The pages of `Extended Erase`.
    ExtendedErasePages(Vec<u8>),
}

pub(super) struct Model {
    configuration: Stm32SerialConfiguration,
    pub(super) flash: Vec<u8>,
    pub(super) operations: Vec<Stm32SerialOperation>,
    state: State,
    baud_rate: Option<u32>,
    /// The bytes that wait for the host, each with the time from which it can read them.
    output: VecDeque<(u64, u8)>,
    /// The time in milliseconds. It moves only when the host waits.
    now: u64,
    /// The time at which the bootloader ends its work.
    busy_until: u64,
    /// The commands that the bootloader took, for [`Stm32SerialFault::SilentAfter`].
    commands: Vec<u8>,
    silent: bool,
    in_reset: bool,
    application: bool,
}

fn exclusive_or(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |sum, byte| sum ^ byte)
}

fn milliseconds(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

impl Model {
    pub(super) fn new(configuration: Stm32SerialConfiguration) -> Model {
        let bootloader = !configuration.reset_lines;
        let mut model = Model {
            flash: alloc::vec![0xff; configuration.pages.iter().sum()],
            configuration,
            operations: Vec::new(),
            state: State::Away,
            baud_rate: None,
            output: VecDeque::new(),
            now: 0,
            busy_until: 0,
            commands: Vec::new(),
            silent: false,
            in_reset: false,
            application: false,
        };
        model.start(bootloader);
        model
    }

    pub(super) fn application_runs(&self) -> bool {
        self.application
    }

    /// The chip starts: its bootloader, or its application.
    pub(super) fn start(&mut self, bootloader: bool) {
        self.state = if bootloader { State::Sync } else { State::Away };
        self.application = !bootloader;
        self.baud_rate = None;
        self.output.clear();
        self.busy_until = self.now;
        self.silent = false;
        self.in_reset = false;
    }

    pub(super) fn set_signals(&mut self, signals: Signals) {
        if !self.configuration.reset_lines {
            return;
        }
        if signals.dtr {
            self.state = State::Away;
            self.application = false;
            self.in_reset = true;
        } else if self.in_reset {
            self.start(signals.rts);
        }
    }

    pub(super) fn wait(&mut self, duration: Duration) {
        self.now = self.now.saturating_add(milliseconds(duration));
    }

    pub(super) fn read(&mut self, buffer: &mut [u8], timeout: Duration) -> usize {
        let limit = self.now.saturating_add(milliseconds(timeout));
        match self.output.front() {
            Some((time, _)) if *time <= limit => self.now = self.now.max(*time),
            _ => {
                self.now = limit;
                return 0;
            }
        }
        let mut count = 0;
        for slot in buffer.iter_mut() {
            match self.output.front() {
                Some((time, byte)) if *time <= self.now => *slot = *byte,
                _ => break,
            }
            self.output.pop_front();
            count += 1;
        }
        count
    }

    fn send(&mut self, bytes: &[u8]) {
        if self.silent {
            return;
        }
        let time = self.busy_until.max(self.now);
        self.output.extend(bytes.iter().map(|byte| (time, *byte)));
    }

    /// The byte comes from the host with even parity.
    pub(super) fn receive(&mut self, byte: u8, baud_rate: u32) {
        if self.baud_rate.is_some_and(|expected| expected != baud_rate) {
            return;
        }
        self.state = match core::mem::replace(&mut self.state, State::Away) {
            State::Away => State::Away,
            State::Sync if byte == SYNC => {
                self.baud_rate = Some(baud_rate);
                self.send(&[ACK]);
                State::Command
            }
            State::Sync => State::Sync,
            State::Command => State::Complement(byte),
            State::Complement(command) if command == !byte => self.command(command),
            State::Complement(_) => self.refuse(),
            State::Address(command, mut bytes) => {
                bytes.push(byte);
                if bytes.len() < 5 {
                    State::Address(command, bytes)
                } else {
                    self.address(command, &bytes)
                }
            }
            State::ReadLength(address, mut bytes) => {
                bytes.push(byte);
                match bytes.as_slice() {
                    [length, complement] if *length == !*complement => {
                        self.read_memory(address, usize::from(*length) + 1)
                    }
                    [_, _] => self.refuse(),
                    _ => State::ReadLength(address, bytes),
                }
            }
            State::WriteData(address, mut bytes) => {
                bytes.push(byte);
                let length = usize::from(bytes[0]) + 1;
                if bytes.len() < length + 2 {
                    State::WriteData(address, bytes)
                } else if exclusive_or(&bytes) == 0 {
                    self.write_memory(address, &bytes[1..=length])
                } else {
                    self.refuse()
                }
            }
            State::ErasePages(mut bytes) => {
                bytes.push(byte);
                // `ff 00` is the mass erase, which the model refuses.
                let mass = bytes[0] == 0xff;
                let count = if mass { 0 } else { usize::from(bytes[0]) + 1 };
                if bytes.len() < count + 2 {
                    State::ErasePages(bytes)
                } else if !mass && exclusive_or(&bytes) == 0 {
                    let pages = bytes[1..=count].iter().map(|page| u16::from(*page));
                    self.erase(pages.collect())
                } else {
                    self.refuse()
                }
            }
            State::ExtendedErasePages(mut bytes) => {
                bytes.push(byte);
                // `fff0` to `ffff` are the special erases, which the model refuses: they have a
                // checksum and no page.
                let count = match bytes.as_slice() {
                    [0xff, 0xf0..=0xff, ..] => 0,
                    [high, low, ..] => usize::from(u16::from_be_bytes([*high, *low])) + 1,
                    _ => 1,
                };
                if bytes.len() < 2 * count + 3 {
                    State::ExtendedErasePages(bytes)
                } else if count > 0 && exclusive_or(&bytes) == 0 {
                    let (pages, _) = bytes[2..2 * count + 2].as_chunks();
                    self.erase(pages.iter().map(|page| u16::from_be_bytes(*page)).collect())
                } else {
                    self.refuse()
                }
            }
        };
    }

    fn refuse(&mut self) -> State {
        self.send(&[NACK]);
        State::Command
    }

    fn accept(&mut self, next: State) -> State {
        self.send(&[ACK]);
        next
    }

    fn command(&mut self, command: u8) -> State {
        let earlier = self
            .commands
            .iter()
            .filter(|seen| **seen == command)
            .count();
        self.commands.push(command);
        for fault in &self.configuration.faults {
            match fault {
                Stm32SerialFault::Refuse(refused) if *refused == command => return self.refuse(),
                Stm32SerialFault::SilentAfter {
                    command: silent,
                    after,
                } if *silent == command && earlier >= *after => self.silent = true,
                _ => {}
            }
        }
        let protected = matches!(command, READ | GO | WRITE | ERASE | EXTENDED_ERASE);
        if protected && self.configuration.read_protected {
            return self.refuse();
        }
        match command {
            GET => {
                let erase = self.configuration.erase_command;
                let commands = [0, 1, 2, 0x11, 0x21, 0x31, erase, 0x63, 0x73, 0x82, 0x92];
                // The number of bytes after this one, less one: the version and the commands.
                self.send(&[ACK, commands.len() as u8, self.configuration.version]);
                self.send(&commands);
                self.accept(State::Command)
            }
            GET_ID => {
                let [high, low] = self.configuration.device_identifier.to_be_bytes();
                self.send(&[ACK, 1, high, low]);
                self.accept(State::Command)
            }
            READ | GO | WRITE => self.accept(State::Address(command, Vec::new())),
            ERASE if self.configuration.erase_command == ERASE => {
                self.accept(State::ErasePages(Vec::new()))
            }
            EXTENDED_ERASE if self.configuration.erase_command == EXTENDED_ERASE => {
                self.accept(State::ExtendedErasePages(Vec::new()))
            }
            _ => self.refuse(),
        }
    }

    fn address(&mut self, command: u8, bytes: &[u8]) -> State {
        let address = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if exclusive_or(bytes) != 0 {
            return self.refuse();
        }
        let in_flash = self.flash_offset(address, 1).is_some();
        match command {
            READ if in_flash || self.in_register_block(address) => {
                self.accept(State::ReadLength(address, Vec::new()))
            }
            WRITE if in_flash && address.is_multiple_of(4) => {
                self.accept(State::WriteData(address, Vec::new()))
            }
            GO if in_flash => {
                self.send(&[ACK]);
                self.operations.push(Stm32SerialOperation::Go(address));
                self.application = true;
                State::Away
            }
            _ => self.refuse(),
        }
    }

    /// The offset of `length` bytes at `address`, when they are in the flash.
    fn flash_offset(&self, address: u32, length: usize) -> Option<usize> {
        let offset = usize::try_from(address.checked_sub(FLASH_BASE)?).ok()?;
        (offset.checked_add(length)? <= self.flash.len()).then_some(offset)
    }

    /// Whether a read can start at `address`, in the block of 256 bytes with the size of the flash.
    fn in_register_block(&self, address: u32) -> bool {
        let register = self.configuration.flash_size_register;
        let readable = !self
            .configuration
            .faults
            .contains(&Stm32SerialFault::FlashSizeUnreadable);
        let block = register & !0xff;
        let starts = if self.configuration.whole_block {
            address == block
        } else {
            address & !0xff == block
        };
        readable && starts
    }

    fn read_memory(&mut self, address: u32, length: usize) -> State {
        let data = if let Some(offset) = self.flash_offset(address, length) {
            let mut data = self.flash[offset..offset + length].to_vec();
            for fault in &self.configuration.faults {
                if let Stm32SerialFault::StuckByte(stuck) = fault
                    && let Some(byte) = stuck
                        .checked_sub(offset)
                        .and_then(|index| data.get_mut(index))
                {
                    *byte = 0;
                }
            }
            data
        } else if self.in_register_block(address)
            && (!self.configuration.whole_block || length == 256)
        {
            let size = (self.flash.len() / 1024) as u16;
            let [low, high] = size.to_le_bytes();
            let register = self.configuration.flash_size_register;
            (address..)
                .take(length)
                .map(|at| match at.checked_sub(register) {
                    Some(0) => low,
                    Some(1) => high,
                    _ => 0xa5,
                })
                .collect()
        } else {
            return self.refuse();
        };
        self.operations
            .push(Stm32SerialOperation::Read { address, length });
        self.send(&[ACK]);
        self.send(&data);
        State::Command
    }

    /// The page that holds a flash offset, with its start and its size.
    fn pages(&self) -> impl Iterator<Item = (u16, usize, usize)> + '_ {
        let mut start = 0;
        (0_u16..)
            .zip(&self.configuration.pages)
            .map(move |(number, size)| {
                let page = (number, start, *size);
                start += size;
                page
            })
    }

    fn is_write_protected(&self, page: u16) -> bool {
        self.configuration
            .faults
            .contains(&Stm32SerialFault::WriteProtected(page))
    }

    fn write_memory(&mut self, address: u32, data: &[u8]) -> State {
        let Some(offset) = self
            .flash_offset(address, data.len())
            .filter(|_| data.len().is_multiple_of(4))
        else {
            return self.refuse();
        };
        let protected: Vec<_> = self
            .pages()
            .filter(|(number, _, _)| self.is_write_protected(*number))
            .map(|(_, start, size)| start..start + size)
            .collect();
        for (at, byte) in (offset..).zip(data) {
            if !protected.iter().any(|page| page.contains(&at)) {
                self.flash[at] &= byte;
            }
        }
        self.operations.push(Stm32SerialOperation::Write {
            address,
            length: data.len(),
        });
        self.accept(State::Command)
    }

    fn erase(&mut self, numbers: Vec<u16>) -> State {
        let pages: Vec<_> = self
            .pages()
            .filter(|(number, _, _)| numbers.contains(number))
            .collect();
        if pages.len() != numbers.len() {
            return self.refuse();
        }
        for (number, start, size) in pages {
            let time = (size as u64 / 1024 * ERASE_PER_KIB).min(LONGEST_ERASE);
            self.busy_until = self.busy_until.max(self.now).saturating_add(time);
            if !self.is_write_protected(number) {
                self.flash[start..start + size].fill(0xff);
            }
        }
        self.operations.push(Stm32SerialOperation::Erase(numbers));
        self.accept(State::Command)
    }
}
