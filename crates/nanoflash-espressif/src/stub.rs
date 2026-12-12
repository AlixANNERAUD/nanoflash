// The load sequence (MEM_BEGIN, MEM_DATA blocks of 0x1800 bytes, or 0x800 over USB-OTG, MEM_END
// with 0 and the entry point, then the `OHAI` frame) follows espflash 4.7.0
// (https://github.com/esp-rs/espflash, src/flasher/mod.rs and
// src/target/flash_target/ram.rs), Copyright (c) 2022-2025 The Espflash
// Project Developers, licensed MIT OR Apache-2.0, and esptool 5.7.0 (loader.py: run_stub,
// mem_begin, mem_block, mem_finish), used as a behaviour reference only. The stub's own
// handling of MEM_END and its greeting are in esp-flasher-stub v1.4.1 (src/command_handler.c,
// src/main.c).

//! Loading Espressif's flasher stub into the RAM of the chip through the ROM loader, and
//! starting it.
//!
//! The stub is a small program that replaces the ROM loader for the rest of the session: it
//! reads the flash faster than the ROM. The read of the flash starts it (see `read.rs`) and
//! reads through it. Writes and erases stay on the ROM loader: they put the chip back in the ROM
//! loader first, with a reset.
//!
//! Without the feature `stub`, this module does not exist, so that the WebAssembly modules do
//! not carry it.

use alloc::format;

use super::command::{self, opcode, words};
use super::{
    BYTE_BUDGET, COMMAND_TIMEOUT, Chip, EspressifBackend, ROM_BAUD_RATE, flash_parameters,
};
use nanoflash_backend::backend::{Progress, ReadSink, Region};
use nanoflash_backend::error::Error;
use nanoflash_layout::manifest::Protocol;
use nanoflash_layout::transport::{PortProvider, SerialPort};

mod read;
pub(crate) use read::STUB_COMMAND_SIZE;

/// The stubs of esp-flasher-stub, written by `hardware/stub/update.sh`.
#[cfg(feature = "stub")]
pub(crate) mod embedded;

/// The largest block a `MEM_DATA` command carries, as esptool and espflash send it.
const RAM_BLOCK_SIZE: u32 = 0x1800;
/// The largest block that the ROM loader takes over USB-OTG (esptool: `USB_OTG_BLOCK_SIZE`).
const USB_OTG_BLOCK_SIZE: u32 = 0x800;
/// The USB vendor identifier of Espressif.
const ESPRESSIF_VENDOR: u16 = 0x303A;
/// The frame the stub sends once it runs.
const GREETING: &[u8] = b"OHAI";
/// The first word of `MEM_END`: 0 runs the code at the entry point.
const RUN: u32 = 0;
/// The end of the 32-bit address space.
const ADDRESS_LIMIT: u64 = 1 << 32;

/// A part of a stub and its address in the RAM of the chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Segment<'a> {
    pub address: u32,
    pub bytes: &'a [u8],
}

/// A flasher stub: its code (`text`) and data, and the address it starts at. The stub clears its
/// own uninitialised data, so nothing else is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stub<'a> {
    pub entry: u32,
    pub text: Segment<'a>,
    pub data: Segment<'a>,
}

/// A segment checked against what `MEM_BEGIN` can carry.
struct Checked<'a> {
    segment: Segment<'a>,
    size: u32,
    blocks: u32,
    block_size: u32,
}

fn check<'a>(name: &str, segment: Segment<'a>, block_size: u32) -> Result<Checked<'a>, Error> {
    let length = segment.bytes.len() as u64;
    let end = u64::from(segment.address).saturating_add(length);
    if end > ADDRESS_LIMIT {
        return Err(Error::OutOfRange {
            what: format!("end of the flasher stub {name} at 0x{:x}", segment.address),
            value: end,
        });
    }
    let size = u32::try_from(length).map_err(|_| Error::OutOfRange {
        what: format!("flasher stub {name} size"),
        value: length,
    })?;
    let blocks = size.div_ceil(block_size);
    Ok(Checked {
        segment,
        size,
        blocks,
        block_size,
    })
}

impl<P: PortProvider> EspressifBackend<'_, P> {
    /// Loads `stub` into RAM through the ROM loader, starts it, and waits for its `OHAI`
    /// greeting. Both segments are checked before the first command. After a success, the chip
    /// answers with the protocol of the stub, not of the ROM loader.
    ///
    /// The load runs at the baud rate the port has when it is called, and does not change it.
    /// After [`connect`](Self::connect), that is the rate `connect` switched to: 460800 through
    /// a UART bridge when [`baud_rate`](crate::EspressifOptions::baud_rate) is `None`. After
    /// [`identify`](Self::identify), it is 115200. esptool and espflash load the stub at 115200
    /// baud and change the baud rate through the stub afterwards. Only loads at 115200 baud are
    /// tested, in QEMU. A caller that wants the order of esptool connects with `identify`, or
    /// with `baud_rate` set to 115200, loads the stub, and then changes the baud rate through
    /// the stub.
    ///
    /// In secure download mode, the ROM loader refuses `MEM_BEGIN`, which returns
    /// [`Error::Rom`] before anything reaches the RAM.
    pub(crate) async fn load_stub(&mut self, stub: &Stub<'_>) -> Result<(), Error> {
        if self.chip.is_none() {
            return Err(Error::NotConnected {
                protocol: Protocol::Espressif,
            });
        }
        let block_size = self.ram_block_size();
        let segments = [
            check("text", stub.text, block_size)?,
            check("data", stub.data, block_size)?,
        ];
        for segment in &segments {
            self.load_segment(segment).await?;
        }
        self.start_stub(stub.entry).await?;
        self.stub_running = true;
        Ok(())
    }

    /// Makes the stub ready to read: loads it at the baud rate of the ROM loader, attaches the
    /// flash, and switches to the baud rate that `connect` planned, through the stub. esptool
    /// and espflash do the same: the ROM loader only gets the baud rate of its start.
    ///
    /// A failure leaves the chip in an unknown state: the caller resets it.
    pub(crate) async fn start_stub_session(&mut self, stub: &Stub<'_>) -> Result<(), Error> {
        if self.baud_rate != ROM_BAUD_RATE {
            self.change_baud_rate(ROM_BAUD_RATE, 0).await?;
        }
        self.load_stub(stub).await?;
        // The stub takes one word, not two, for the attachment.
        self.command(opcode::SPI_ATTACH, &words(&[0])).await?;
        self.command(opcode::SPI_SET_PARAMS, &flash_parameters(self.flash_size))
            .await?;
        if self.target_baud_rate != ROM_BAUD_RATE {
            // The stub wants the rate that the port has now as the second word.
            self.change_baud_rate(self.target_baud_rate, ROM_BAUD_RATE)
                .await?;
        }
        Ok(())
    }

    /// Puts the chip back in the ROM loader when a stub runs: resets it into download mode and
    /// connects again. The ROM loader does the writes and the erases.
    pub(crate) async fn return_to_rom(&mut self, progress: &mut dyn Progress) -> Result<(), Error> {
        if self.stub_running {
            self.connect_with(progress, true).await?;
        }
        Ok(())
    }

    /// Reads the range through `stub`, which the first call loads. When the stub does not start,
    /// says so, resets the chip into download mode, connects again (with the attempts of a first
    /// connection) and reads through the ROM loader. With the reset `none`, the chip does not
    /// leave the stub, and the connection fails.
    pub(crate) async fn read_through_stub(
        &mut self,
        stub: &Stub<'_>,
        region: Region,
        sink: &mut dyn ReadSink,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        if !self.stub_running
            && let Err(error) = self.start_stub_session(stub).await
        {
            // A transport error ends the session: the port is gone. The other errors mean that
            // the chip refused or did not answer.
            if !matches!(
                error,
                Error::Rom { .. }
                    | Error::Stub { .. }
                    | Error::NoResponse { .. }
                    | Error::InvalidResponse { .. }
            ) {
                return Err(error);
            }
            progress.message(&format!(
                "the flasher stub did not start ({error}): reading through the ROM loader"
            ));
            // Whether the stub runs or not is not known: a reset and a connection tell.
            self.connect_with(progress, true).await?;
        }
        // The stub of esp-flasher-stub v1.4.1 does not restart the chip when asked (`FLASH_END`
        // and `RUN_USER_CODE` do nothing): only a reset of the board does. When the board has
        // no reset lines, `reset_to_application` tells it, whether the read succeeds or not.
        self.read_range(region, sink, progress).await
    }

    /// The stub to read through, or `None` for the ROM loader: when the option `no_stub` is set,
    /// when no stub exists for the chip, and on an ESP32-S3 with secure boot.
    #[cfg(feature = "stub")]
    pub(crate) fn stub_to_use(
        &self,
        chip: Chip,
        progress: &mut dyn Progress,
    ) -> Option<Stub<'static>> {
        if self.options.no_stub {
            return None;
        }
        let stub = embedded::for_chip(chip)?;
        if chip == Chip::Esp32S3 && self.secure_boot {
            // A bug in the ROM of the ESP32-S3 stops the stub when secure boot is on. esptool
            // works around it with a pointer in the RAM of the ROM. nanoflash does not.
            progress.message(
                "secure boot is on, and the ROM of the ESP32-S3 cannot start the flasher stub then: reading through the ROM loader",
            );
            return None;
        }
        Some(stub)
    }

    /// The size of the blocks that load the stub. The ROM loader of a chip with USB-OTG cannot
    /// take the large blocks over it: esptool caps them when the port is the USB-OTG device of
    /// the chip, and also when the port has no USB identity, because USB-OTG cannot be ruled out
    /// then. Other ports accept the small blocks too, so the cap only costs a few more commands.
    fn ram_block_size(&self) -> u32 {
        let Some(product) = self.chip.and_then(Chip::usb_otg_product) else {
            return RAM_BLOCK_SIZE;
        };
        match self.port.identity() {
            Some(identity)
                if identity.vendor != ESPRESSIF_VENDOR || identity.product != product =>
            {
                RAM_BLOCK_SIZE
            }
            _ => USB_OTG_BLOCK_SIZE,
        }
    }

    /// Writes one segment into RAM with `MEM_BEGIN` and `MEM_DATA`; an empty one sends nothing.
    async fn load_segment(&mut self, checked: &Checked<'_>) -> Result<(), Error> {
        if checked.size == 0 {
            return Ok(());
        }
        self.command(
            opcode::MEM_BEGIN,
            &words(&[
                checked.size,
                checked.blocks,
                checked.block_size,
                checked.segment.address,
            ]),
        )
        .await?;
        let blocks = checked.segment.bytes.chunks(checked.block_size as usize);
        for (sequence, block) in (0_u32..).zip(blocks) {
            let (payload, checksum) = command::block(block, sequence);
            self.command_with(opcode::MEM_DATA, &payload, checksum, COMMAND_TIMEOUT)
                .await?;
        }
        Ok(())
    }

    /// Sends `MEM_END` with the entry point, and waits for the greeting of the stub. The ROM
    /// loader can jump to the stub before its answer to `MEM_END` is out, so a missing or broken
    /// answer is not an error; a refusal is. A known case is not handled and not tested: an
    /// answer cut before its closing `0xc0`. The decoder then takes the opening `0xc0` of the
    /// greeting as the end of that answer, and the greeting is lost. A run on the hardware will
    /// tell whether the ROM loader cuts its answer.
    async fn start_stub(&mut self, entry: u32) -> Result<(), Error> {
        let code = opcode::MEM_END;
        self.send(code, &words(&[RUN, entry]), 0).await?;
        let mut answered = false;
        let mut received: usize = 0;
        loop {
            while let Some(frame) = self.frames.pop_front() {
                if frame == GREETING {
                    return Ok(());
                }
                match command::parse_response(&frame, command::ROM_STATUS_LENGTH) {
                    Some(response) if response.opcode == code && response.status != 0 => {
                        return Err(Error::Rom {
                            command: command::name(code),
                            code: response.error,
                        });
                    }
                    Some(response) if response.opcode == code => answered = true,
                    _ => {}
                }
            }
            let no_greeting = || Error::InvalidResponse {
                command: command::name(code),
                message: format!(
                    "the flasher stub at 0x{entry:08x} did not send its greeting (OHAI)"
                ),
            };
            if received >= BYTE_BUDGET {
                return Err(no_greeting());
            }
            let count = self.read_chunk(COMMAND_TIMEOUT).await?;
            if count == 0 {
                return Err(if answered {
                    no_greeting()
                } else {
                    Error::NoResponse {
                        command: command::name(code),
                    }
                });
            }
            received = received.saturating_add(count);
        }
    }
}

#[cfg(test)]
mod tests;
