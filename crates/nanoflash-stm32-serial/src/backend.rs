//! The connection with the bootloader, and the exchange of one command.

mod flash;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use nanoflash_backend::backend::{ChipInformation, Progress};
use nanoflash_backend::error::Error;
use nanoflash_backend::touch::run_steps;
use nanoflash_layout::manifest::{Protocol, ResetSequence};
use nanoflash_layout::transport::{Duration, Parity, SerialPort};

use crate::chip::{Chip, Page};
use crate::{command, device_error};

/// The address of the flash offset 0 in the memory map of the chips.
pub const FLASH_BASE: u64 = 0x0800_0000;
/// The baud rate when none is requested: the highest rate that AN2606 gives for every chip.
const BAUD_RATE: u32 = 115_200;
/// How many times the backend resets the board (`custom`) and looks for the bootloader.
const ATTEMPTS: u8 = 3;
/// How long the bootloader may take to answer `7f` or a command.
const ANSWER_TIMEOUT: Duration = Duration::from_millis(500);
/// How long it may take to program a block of 256 bytes, which the host may still be sending.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the line must be quiet before the first byte.
const QUIET: Duration = Duration::from_millis(50);
/// How many reads of [`QUIET`] wait for a quiet line at most (2 s): an application that prints
/// without end cannot hold up the connection.
const DRAIN_READS: u8 = 40;

/// How the backend connects.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct Stm32SerialOptions {
    /// The baud rate, 115200 by default. The bootloader finds the rate from the first byte after
    /// a reset, and keeps it until the next reset.
    pub baud_rate: Option<u32>,
}

/// What `connect` found out, which the later commands need.
struct Session {
    chip: &'static Chip,
    /// The size of the flash, when the bootloader gave it.
    flash_size: Option<u64>,
    /// Whether the read protection is on: the bootloader refuses every command on the memory.
    protected: bool,
    /// Whether the bootloader has `Extended Erase` instead of `Erase`.
    extended: bool,
    /// The pages that this session erased and did not write.
    blank: Vec<u16>,
    /// Whether this session erased or wrote something.
    changed: bool,
}

/// A connection to the serial bootloader of an STM32.
///
/// The bootloader never changes its protections here: with the read protection, `connect` works
/// and tells the chip, and every other operation is refused.
pub struct Stm32SerialBackend<S: SerialPort> {
    port: S,
    reset: ResetSequence,
    options: Stm32SerialOptions,
    session: Option<Session>,
}

impl<S: SerialPort> Stm32SerialBackend<S> {
    /// A backend over `port`. Without a `reset`, or with `none`, the user starts the bootloader.
    /// `custom` moves DTR and RTS on a board that connects them to the reset and to BOOT0. The
    /// other sequences do not apply.
    pub fn new(
        port: S,
        reset: Option<ResetSequence>,
        options: Stm32SerialOptions,
    ) -> Result<Self, Error> {
        let reset = match reset {
            None => ResetSequence::None,
            Some(sequence @ (ResetSequence::None | ResetSequence::Custom(_))) => sequence,
            Some(sequence) => {
                return Err(Error::UnsupportedReset {
                    protocol: Protocol::Stm32Serial,
                    reset: sequence.name().into(),
                });
            }
        };
        Ok(Stm32SerialBackend {
            port,
            reset,
            options,
            session: None,
        })
    }

    /// The chip found by the last successful [`connect`](Self::connect).
    pub fn chip(&self) -> Option<&'static Chip> {
        self.session.as_ref().map(|session| session.chip)
    }

    /// The page that an erase at this flash offset changes, once connected.
    pub fn erased_page_at(&self, offset: u64) -> Option<Page> {
        self.chip()?.page_at(offset)
    }

    /// Whether the application may be started after a failure: not after this session erased or
    /// wrote something, because the flash may be incomplete.
    pub fn starts_after_failure(&self) -> bool {
        !self.session.as_ref().is_some_and(|session| session.changed)
    }

    fn session(&self) -> Result<&Session, Error> {
        self.session.as_ref().ok_or(Error::NotConnected {
            protocol: Protocol::Stm32Serial,
        })
    }

    /// Finds the bootloader and reads the chip, its flash size and its commands. It also works
    /// when an earlier connection at the same baud rate left the bootloader waiting for a command.
    pub async fn connect(&mut self, progress: &mut dyn Progress) -> Result<ChipInformation, Error> {
        self.session = None;
        let baud_rate = self.options.baud_rate.unwrap_or(BAUD_RATE);
        self.port.set_baud_rate(baud_rate).await?;
        self.port.set_parity(Parity::Even).await?;
        let mut commands = None;
        for _ in 0..ATTEMPTS {
            if let ResetSequence::Custom(steps) = &self.reset {
                run_steps(&mut self.port, steps).await?;
            }
            self.drain().await?;
            if self.synchronise().await? {
                commands = self.commands().await?;
            }
            if commands.is_some() {
                break;
            }
        }
        let commands = commands.ok_or_else(|| self.no_bootloader(baud_rate))?;
        let extended = commands.contains(&command::EXTENDED_ERASE);
        let known = [command::READ_MEMORY, command::GO, command::WRITE_MEMORY];
        if !known.iter().all(|known| commands.contains(known))
            || !(extended || commands.contains(&command::ERASE))
        {
            return Err(device_error(format!(
                "the bootloader has the commands {commands:02x?}, and nanoflash needs 11, 21, 31, and 43 or 44"
            )));
        }
        let chip = self.identify().await?;
        if chip.names.len() > 1 {
            progress.message(&format!(
                "the device ID 0x{:03x} is the one of {}: the bootloader does not tell them apart",
                chip.identifier,
                chip.names.join(", "),
            ));
        }
        let (protected, flash_size) = self.flash_size(chip).await?;
        if protected {
            progress.message(PROTECTED);
        } else if flash_size.is_none() {
            progress.message("the bootloader did not give the size of the flash");
        }
        self.session = Some(Session {
            chip,
            flash_size,
            protected,
            extended,
            blank: Vec::new(),
            changed: false,
        });
        Ok(ChipInformation {
            protocol: Protocol::Stm32Serial,
            chip: chip.name.into(),
            flash_size,
            secure_download_mode: false,
            usb: self.port.identity(),
            writable_from: None,
            writable_to: None,
            erases_to_end: false,
        })
    }

    fn no_bootloader(&self, baud_rate: u32) -> Error {
        let reset = if self.reset == ResetSequence::None {
            "set BOOT0 to 1 and BOOT1 to 0, press the reset button of the board, and try again (press it again before each try at another baud rate)"
        } else {
            "check the reset sequence \"custom\" of the board in the manifest, or set BOOT0 to 1 and press the reset button by hand with the reset \"none\""
        };
        device_error(format!(
            "no STM32 bootloader answered on the port at {baud_rate} baud: {reset}. Check also that the adapter is on the pins of the bootloader (USART1, PA9 and PA10, on most chips), with TX and RX crossed"
        ))
    }

    /// Drops what the port sends until it is quiet, for [`DRAIN_READS`] reads at most.
    async fn drain(&mut self) -> Result<(), Error> {
        let mut buffer = [0; 64];
        for _ in 0..DRAIN_READS {
            if self.port.read(&mut buffer, QUIET).await? == 0 {
                break;
            }
        }
        Ok(())
    }

    /// Reads one byte; `None` when nothing came within `timeout`.
    async fn read_byte(&mut self, timeout: Duration) -> Result<Option<u8>, Error> {
        let mut byte = [0];
        let count = self.port.read(&mut byte, timeout).await?;
        Ok((count > 0).then_some(byte[0]))
    }

    /// Sends `7f` until the bootloader waits for a command.
    ///
    /// After a reset, the bootloader accepts the first one. When it waits for a command already,
    /// it takes the first one as a half of a command and refuses the second one.
    async fn synchronise(&mut self) -> Result<bool, Error> {
        for _ in 0..2 {
            self.port.write(&[command::SYNC]).await?;
            match self.read_byte(ANSWER_TIMEOUT).await? {
                Some(command::ACCEPTED | command::REFUSED) => return Ok(true),
                Some(_) => return Ok(false),
                None => {}
            }
        }
        Ok(false)
    }

    /// The commands of the bootloader; `None` when the answer is not one of a bootloader, for
    /// example when an application answered `7f`.
    async fn commands(&mut self) -> Result<Option<Vec<u8>>, Error> {
        self.port.write(&[command::GET, !command::GET]).await?;
        if self.read_byte(ANSWER_TIMEOUT).await? != Some(command::ACCEPTED) {
            return Ok(None);
        }
        // The number of commands, then the version, the commands and the end of the answer.
        let Some(count) = self.read_byte(ANSWER_TIMEOUT).await? else {
            return Ok(None);
        };
        let mut answer = alloc::vec![0; usize::from(count).saturating_add(2)];
        let whole = self.read_exactly(&mut answer).await?;
        Ok(match answer.as_slice() {
            [_version, commands @ .., command::ACCEPTED] if whole => Some(commands.to_vec()),
            _ => None,
        })
    }

    /// Fills `buffer`; `false` when the bytes stop to come.
    async fn read_exactly(&mut self, buffer: &mut [u8]) -> Result<bool, Error> {
        let mut received: usize = 0;
        while let Some(rest) = buffer.get_mut(received..).filter(|rest| !rest.is_empty()) {
            let count = self.port.read(rest, ANSWER_TIMEOUT).await?;
            if count == 0 {
                return Ok(false);
            }
            received = received.saturating_add(count);
        }
        Ok(true)
    }

    async fn identify(&mut self) -> Result<&'static Chip, Error> {
        let what = || String::from("the device ID");
        self.send(command::GET_ID, what).await?;
        // The number of bytes less one (1), the identifier, the end of the answer.
        let mut answer = [0; 4];
        if !self.read_exactly(&mut answer).await? {
            return Err(no_answer(&what()));
        }
        match answer {
            [1, high, low, command::ACCEPTED] => {
                let identifier = u16::from_be_bytes([high, low]);
                Chip::from_identifier(identifier).ok_or_else(|| Error::UnknownChip {
                    detail: format!("device ID 0x{identifier:03x} of an STM32"),
                })
            }
            _ => Err(device_error(format!(
                "the bootloader gave the device ID as {answer:02x?}"
            ))),
        }
    }

    /// Whether the read protection is on, and the size of the flash when the register has one that
    /// the chip can have.
    async fn flash_size(&mut self, chip: &Chip) -> Result<(bool, Option<u64>), Error> {
        let (start, length) = chip.flash_size_read();
        let what = || String::from("the size of the flash");
        // Only the read protection makes the bootloader refuse the command itself.
        if !self.request_command(command::READ_MEMORY, what).await? {
            return Ok((true, None));
        }
        let mut buffer = [0; command::BLOCK];
        let block = buffer.get_mut(..length).unwrap_or_default();
        if !self.read_block(start, block, what).await? {
            return Ok((false, None));
        }
        let index =
            usize::try_from(chip.flash_size_register.saturating_sub(start)).unwrap_or(usize::MAX);
        let size = match block.get(index..).unwrap_or_default() {
            [low, high, ..] => u64::from(u16::from_le_bytes([*low, *high])).saturating_mul(1024),
            _ => 0,
        };
        // The flash ends with a page.
        let whole = size
            .checked_sub(1)
            .and_then(|last| chip.page_at(last))
            .is_some_and(|page| page.offset.saturating_add(page.size) == size);
        Ok((false, whole.then_some(size)))
    }

    /// Sends `bytes` and waits for the answer of the bootloader: `true` when it accepts them,
    /// `false` when it refuses them. `what` names the operation in an error.
    async fn request(
        &mut self,
        bytes: &[u8],
        timeout: Duration,
        what: impl Fn() -> String,
    ) -> Result<bool, Error> {
        self.port.write(bytes).await?;
        match self.read_byte(timeout).await? {
            Some(command::ACCEPTED) => Ok(true),
            Some(command::REFUSED) => Ok(false),
            Some(other) => Err(device_error(format!(
                "the bootloader answered 0x{other:02x} during {}: check the wires between the adapter and the board, or use a lower baud rate",
                what()
            ))),
            None => Err(no_answer(&what())),
        }
    }

    /// Sends a command; `false` when the bootloader refuses it.
    async fn request_command(
        &mut self,
        command: u8,
        what: impl Fn() -> String,
    ) -> Result<bool, Error> {
        self.request(&[command, !command], ANSWER_TIMEOUT, what)
            .await
    }

    /// Sends a command, which the bootloader must accept.
    async fn send(&mut self, command: u8, what: impl Fn() -> String) -> Result<(), Error> {
        if self.request_command(command, &what).await? {
            Ok(())
        } else {
            Err(refused(&what()))
        }
    }

    /// The rest of `Read Memory`, after the command: `false` when the bootloader refuses the
    /// address or the length.
    async fn read_block(
        &mut self,
        address: u32,
        buffer: &mut [u8],
        what: impl Fn() -> String,
    ) -> Result<bool, Error> {
        let address = command::address(address);
        let length = command::read_length(buffer.len());
        if !self.request(&address, ANSWER_TIMEOUT, &what).await?
            || !self.request(&length, ANSWER_TIMEOUT, &what).await?
        {
            return Ok(false);
        }
        if self.read_exactly(buffer).await? {
            Ok(true)
        } else {
            Err(no_answer(&what()))
        }
    }
}

const PROTECTED: &str = "the read protection of the chip is on: its bootloader refuses to read, erase, write or start the flash. nanoflash does not remove this protection, because that erases the whole flash: use STM32CubeProgrammer";

fn no_answer(what: &str) -> Error {
    device_error(format!(
        "the bootloader stopped to answer during {what}: check the wires, then reset the board into its bootloader and try again"
    ))
}

fn refused(what: &str) -> Error {
    device_error(format!("the bootloader refused {what}"))
}

#[cfg(test)]
mod tests;
