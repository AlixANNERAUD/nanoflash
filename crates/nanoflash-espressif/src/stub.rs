// The load sequence (MEM_BEGIN, MEM_DATA blocks of 0x1800 bytes, MEM_END with 0 and the entry
// point, then the `OHAI` frame) follows espflash 4.7.0 (https://github.com/esp-rs/espflash,
// src/flasher/mod.rs and src/target/flash_target/ram.rs), Copyright (c) 2022-2025 The Espflash
// Project Developers, licensed MIT OR Apache-2.0, and esptool 5.7.0 (loader.py: run_stub,
// mem_begin, mem_block, mem_finish), used as a behaviour reference only. The stub's own
// handling of MEM_END and its greeting are in esp-flasher-stub v1.4.1 (src/command_handler.c,
// src/main.c).

//! Loading Espressif's flasher stub into the RAM of the chip through the ROM loader, and
//! starting it.
//!
//! The stub is a small program that replaces the ROM loader for the rest of the session: it
//! reads the flash faster than the ROM. The read through the stub is not written yet, so
//! nothing outside the tests calls the loader.

#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the read through the stub is the only caller, and comes next"
    )
)]

use alloc::format;

use super::command::{self, opcode, words};
use super::{BYTE_BUDGET, COMMAND_TIMEOUT, EspressifBackend};
use nanoflash_backend::error::Error;
use nanoflash_layout::manifest::Protocol;
use nanoflash_layout::transport::PortProvider;

/// The stubs of esp-flasher-stub, written by `hardware/stub/update.sh`.
#[cfg(feature = "stub")]
pub(crate) mod embedded;

/// The largest block a `MEM_DATA` command carries, as esptool and espflash send it.
const RAM_BLOCK_SIZE: u32 = 0x1800;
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
}

fn check<'a>(name: &str, segment: Segment<'a>) -> Result<Checked<'a>, Error> {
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
    let blocks = size.div_ceil(RAM_BLOCK_SIZE);
    Ok(Checked {
        segment,
        size,
        blocks,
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
        let segments = [check("text", stub.text)?, check("data", stub.data)?];
        for segment in &segments {
            self.load_segment(segment).await?;
        }
        self.start_stub(stub.entry).await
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
                RAM_BLOCK_SIZE,
                checked.segment.address,
            ]),
        )
        .await?;
        let blocks = checked.segment.bytes.chunks(RAM_BLOCK_SIZE as usize);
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
                match command::parse_response(&frame) {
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
