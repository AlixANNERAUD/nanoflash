//! The serial bootloader of an STM32 in memory, to test an engine without a board.
//!
//! The model follows AN3155 (the protocol) and AN2606 (the memories of each chip) of
//! STMicroelectronics. It does not depend on the engine. It was not compared with a real chip.
//!
//! - The line: the bootloader needs even parity, and it takes its baud rate from the first `7f`
//!   after a reset. Bytes with another baud rate or without parity are lost.
//! - The commands `Get`, `Get ID`, `Read Memory`, `Write Memory`, `Go`, `Erase` and `Extended
//!   Erase`, with their checksums. A byte pair that is not a command gets `1f`, so a second `7f 7f`
//!   gets it too.
//! - The flash: an erase of a page takes time, and a write only clears bits.
//! - The read protection: `Read Memory`, `Write Memory`, `Go` and the erase are refused.
//! - A page with a write protection: the erase and the write end as if they were good, and nothing
//!   changes (AN3155 says that no error is returned).
//! - The register with the size of the flash. On the STM32F4, only a read of the whole block of 256
//!   bytes that holds it works, as the tool stm32loader reports.
//! - With [`Stm32SerialConfiguration::with_reset_lines`], DTR holds the reset and RTS sets BOOT0.
//!
//! `Get Version`, the protection commands and the mass erase are not modelled: they get `1f`.

mod model;

use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;

use nanoflash_layout::transport::{
    DeviceFilter, Duration, Parity, PortProvider, SerialPort, Signals, TransportError, UsbIdentity,
};

use model::Model;

/// A failure that the simulated bootloader shows.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stm32SerialFault {
    /// The bootloader refuses this command with `1f`.
    Refuse(u8),
    /// The bootloader accepts `after` commands of this kind, then it stops to answer.
    SilentAfter {
        /// The command.
        command: u8,
        /// How many of them it answers.
        after: usize,
    },
    /// The page has a write protection: an erase and a write end as if they were good.
    WriteProtected(u16),
    /// The bootloader refuses to read the register with the size of the flash.
    FlashSizeUnreadable,
    /// The byte at this offset of the flash reads as `00`.
    StuckByte(usize),
}

/// A command that the bootloader ran.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stm32SerialOperation {
    /// `Read Memory`.
    Read {
        /// The address of the first byte.
        address: u32,
        /// The number of bytes.
        length: usize,
    },
    /// `Write Memory`.
    Write {
        /// The address of the first byte.
        address: u32,
        /// The number of bytes.
        length: usize,
    },
    /// `Erase` or `Extended Erase`, with the pages.
    Erase(Vec<u16>),
    /// `Go`.
    Go(u32),
}

/// What a simulated chip is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stm32SerialConfiguration {
    pub(crate) device_identifier: u16,
    pub(crate) version: u8,
    /// `43` (`Erase`) or `44` (`Extended Erase`).
    pub(crate) erase_command: u8,
    /// The size of each page, from the start of the flash.
    pub(crate) pages: Vec<usize>,
    pub(crate) flash_size_register: u32,
    /// Whether only a read of the whole block of 256 bytes gives the register.
    pub(crate) whole_block: bool,
    pub(crate) read_protected: bool,
    pub(crate) reset_lines: bool,
    pub(crate) faults: Vec<Stm32SerialFault>,
}

impl Stm32SerialConfiguration {
    /// An STM32F103C8 or CB (medium density) with 128 pages of 1 KiB: the chip of a Blue Pill.
    pub fn stm32f103() -> Stm32SerialConfiguration {
        Stm32SerialConfiguration {
            device_identifier: 0x410,
            version: 0x22,
            erase_command: 0x43,
            pages: alloc::vec![0x400; 128],
            flash_size_register: 0x1fff_f7e0,
            whole_block: false,
            read_protected: false,
            reset_lines: false,
            faults: Vec::new(),
        }
    }

    /// An STM32F411xE with 512 KiB: four sectors of 16 KiB, one of 64 KiB and three of 128 KiB.
    pub fn stm32f411() -> Stm32SerialConfiguration {
        let mut pages = alloc::vec![0x4000; 4];
        pages.push(0x1_0000);
        pages.extend([0x2_0000; 3]);
        Stm32SerialConfiguration {
            device_identifier: 0x431,
            version: 0x31,
            erase_command: 0x44,
            pages,
            flash_size_register: 0x1fff_7a22,
            whole_block: true,
            ..Stm32SerialConfiguration::stm32f103()
        }
    }

    /// The same chip with another device identifier.
    pub fn with_device_identifier(mut self, identifier: u16) -> Stm32SerialConfiguration {
        self.device_identifier = identifier;
        self
    }

    /// The chip has the read protection.
    pub fn with_read_protection(mut self) -> Stm32SerialConfiguration {
        self.read_protected = true;
        self
    }

    /// The board connects DTR to the reset (asserted: the chip is held in reset) and RTS to BOOT0
    /// (asserted: the next start is the bootloader). The application runs first.
    pub fn with_reset_lines(mut self) -> Stm32SerialConfiguration {
        self.reset_lines = true;
        self
    }

    /// Adds a failure.
    pub fn with_fault(mut self, fault: Stm32SerialFault) -> Stm32SerialConfiguration {
        self.faults.push(fault);
        self
    }
}

/// A simulated chip in its serial bootloader. Clones share the chip.
#[derive(Clone)]
pub struct Stm32SerialSimulator {
    model: Rc<RefCell<Model>>,
}

impl Stm32SerialSimulator {
    /// A chip that has just started its bootloader, with its flash erased. With
    /// [`Stm32SerialConfiguration::with_reset_lines`], its application runs instead.
    pub fn new(configuration: Stm32SerialConfiguration) -> Stm32SerialSimulator {
        Stm32SerialSimulator {
            model: Rc::new(RefCell::new(Model::new(configuration))),
        }
    }

    /// The port of the serial adapter. Like a real one, it opens without parity.
    pub fn port(&self) -> Stm32SerialPort {
        Stm32SerialPort {
            model: Rc::clone(&self.model),
            baud_rate: 115_200,
            parity: Parity::None,
        }
    }

    /// A provider that finds no other port: a serial adapter stays on the bus during a reset.
    pub fn provider(&self) -> Stm32SerialProvider {
        Stm32SerialProvider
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

    /// The commands that changed or read a memory, and the starts, in order.
    pub fn operations(&self) -> Vec<Stm32SerialOperation> {
        self.model.borrow().operations.clone()
    }

    /// Whether the application runs.
    pub fn application_runs(&self) -> bool {
        self.model.borrow().application_runs()
    }

    /// The user holds BOOT0 high and presses the reset button.
    pub fn enter_bootloader(&self) {
        self.model.borrow_mut().start(true);
    }
}

/// The port of a simulated chip.
pub struct Stm32SerialPort {
    model: Rc<RefCell<Model>>,
    baud_rate: u32,
    parity: Parity,
}

impl SerialPort for Stm32SerialPort {
    async fn read(
        &mut self,
        buffer: &mut [u8],
        timeout: Duration,
    ) -> Result<usize, TransportError> {
        Ok(self.model.borrow_mut().read(buffer, timeout))
    }

    async fn write(&mut self, data: &[u8]) -> Result<(), TransportError> {
        let mut model = self.model.borrow_mut();
        for byte in data {
            if self.parity == Parity::Even {
                model.receive(*byte, self.baud_rate);
            }
        }
        Ok(())
    }

    async fn set_baud_rate(&mut self, baud_rate: u32) -> Result<(), TransportError> {
        self.baud_rate = baud_rate;
        Ok(())
    }

    async fn set_parity(&mut self, parity: Parity) -> Result<(), TransportError> {
        self.parity = parity;
        Ok(())
    }

    async fn set_signals(&mut self, signals: Signals) -> Result<(), TransportError> {
        self.model.borrow_mut().set_signals(signals);
        Ok(())
    }

    async fn sleep(&mut self, duration: Duration) {
        self.model.borrow_mut().wait(duration);
    }

    fn identity(&self) -> Option<UsbIdentity> {
        None
    }
}

/// The provider of a simulated chip.
pub struct Stm32SerialProvider;

impl PortProvider for Stm32SerialProvider {
    type Port = Stm32SerialPort;

    async fn open(
        &mut self,
        filter: &DeviceFilter,
        _baud_rate: u32,
        _timeout: Duration,
    ) -> Result<Stm32SerialPort, TransportError> {
        Err(TransportError::NotFound {
            filter: alloc::format!("{filter}"),
        })
    }
}

#[cfg(test)]
mod tests;
