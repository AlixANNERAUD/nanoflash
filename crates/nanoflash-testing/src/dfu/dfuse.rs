// The commands follow STMicroelectronics' application note AN3156 (USB DFU protocol used in the
// STM32 bootloader). They are written from the note and from observing dfu-util and dfu-core; no
// code is taken from any of them.

//! The DfuSe extension of the model: the commands of block 0, the address pointer, the pages of
//! the memories, and the leave command.
//!
//! The memory behaves as flash does. A write can only clear bits, so a page that was not erased
//! first does not hold the data, and the device then reports `errVERIFY`, as the STM32 bootloader
//! does after it programs and reads back.

use alloc::vec;
use alloc::vec::Vec;

use nanoflash_layout::transport::TransportError;

use super::model::{ERR_TARGET, ERR_UNKNOWN, ERR_VENDOR, ERR_VERIFY, ERR_WRITE, MANIFEST, Model};
use super::{Fault, MemoryMap, Operation, Target};

const GET_COMMANDS: u8 = 0x00;
const SET_POINTER: u8 = 0x21;
const ERASE: u8 = 0x41;
const READ_UNPROTECT: u8 = 0x92;
/// The shortest and the longest block of data that the bootloader takes (AN3156).
pub(super) const MINIMUM_BLOCK: usize = 2;
pub(super) const MAXIMUM_BLOCK: usize = 2048;

/// A page of the selected memory.
struct Page {
    /// The address of its first byte.
    start: u32,
    /// Its size in bytes.
    size: u32,
    /// The bit field of the page: bit 0 readable, bit 1 erasable, bit 2 writable.
    attributes: u8,
}

impl Page {
    fn end(&self) -> u32 {
        self.start.saturating_add(self.size)
    }
}

/// Whether `data` is a command of DfuSe in the block `block`. The commands are in block 0. A
/// device stalls anything else in the blocks 0 and 1.
pub(super) fn is_command(block: u16, data: &[u8]) -> bool {
    matches!(
        (block, data),
        (
            0,
            [SET_POINTER | ERASE, _, _, _, _] | [ERASE | READ_UNPROTECT | GET_COMMANDS]
        )
    )
}

impl Model {
    pub(super) fn is_dfuse(&self) -> bool {
        self.configuration.version == 0x011a
    }

    fn map(&self) -> Option<&MemoryMap> {
        self.configuration
            .alternates
            .get(usize::from(self.alternate))?
            .memory
            .as_ref()
    }

    fn page_at(&self, address: u32) -> Option<Page> {
        let map = self.map()?;
        let mut start = map.address;
        for run in &map.runs {
            let end = start.checked_add(run.count.checked_mul(run.size)?)?;
            if address >= start && address < end {
                let page = (address - start) / run.size;
                return Some(Page {
                    start: start + page * run.size,
                    size: run.size,
                    attributes: run.attributes,
                });
            }
            start = end;
        }
        None
    }

    /// The pages that `address..address + length` touches, or `None` when the range leaves the
    /// memory.
    fn pages_in(&self, address: u32, length: usize) -> Option<Vec<Page>> {
        let end = address.checked_add(u32::try_from(length).ok()?)?;
        let mut pages = Vec::new();
        let mut at = address;
        while at < end {
            let page = self.page_at(at)?;
            at = page.end();
            pages.push(page);
        }
        Some(pages)
    }

    /// The size that the address of a block uses: the length of the request, or the transfer size
    /// for a device with [`Fault::AddressByTransferSize`].
    fn block_size(&self, length: usize) -> u32 {
        if self.has_fault(&Fault::AddressByTransferSize) {
            u32::from(self.configuration.transfer_size)
        } else {
            u32::try_from(length).unwrap_or(u32::MAX)
        }
    }

    /// Whether a [`Fault::WriteProtected`] covers `page`.
    fn is_write_protected(&self, page: &Page) -> bool {
        self.faults.iter().any(|fault| {
            matches!(fault, Fault::WriteProtected(address)
                if (page.start..page.end()).contains(address))
        })
    }

    fn offset(&self, address: u32) -> Option<usize> {
        usize::try_from(address.checked_sub(self.map()?.address)?).ok()
    }

    fn memory_mut(&mut self) -> Option<&mut Vec<u8>> {
        self.memories.get_mut(usize::from(self.alternate))
    }

    /// Takes the fault that fails this operation, and gives its status. A `Fail`, and a
    /// `FailAfter` with no success left, fire: the first of them goes. When none fires, the
    /// operation is a success, and every `FailAfter` of this target counts it.
    fn take_failure(&mut self, target: Target) -> Option<u8> {
        let firing = self.faults.iter().position(|fault| match fault {
            Fault::Fail { target: known, .. } => *known == target,
            Fault::FailAfter {
                target: known,
                successes,
                ..
            } => *known == target && *successes == 0,
            _ => false,
        });
        let Some(position) = firing else {
            for fault in &mut self.faults {
                if let Fault::FailAfter {
                    target: known,
                    successes,
                    ..
                } = fault
                    && *known == target
                {
                    *successes = successes.saturating_sub(1);
                }
            }
            return None;
        };
        match self.faults.remove(position) {
            Fault::Fail { status, .. } | Fault::FailAfter { status, .. } => Some(status),
            _ => None,
        }
    }

    /// Runs the command or the write of a download at the first status request. It returns the
    /// time that the work takes in milliseconds, and sets `status` when it fails.
    pub(super) fn dfuse_execute(&mut self, block: u16, data: &[u8]) -> u64 {
        match (block, data) {
            (0, [SET_POINTER, a, b, c, d]) => {
                self.set_pointer(u32::from_le_bytes([*a, *b, *c, *d]))
            }
            (0, [ERASE, a, b, c, d]) => self.erase_page(u32::from_le_bytes([*a, *b, *c, *d])),
            (0, [ERASE]) => self.mass_erase(),
            (0, [READ_UNPROTECT]) => {
                self.operations.push(Operation::ReadUnprotect);
                for memory in &mut self.memories {
                    memory.fill(0xff);
                }
                self.faults.retain(|fault| *fault != Fault::ReadProtected);
                100
            }
            (0, [GET_COMMANDS]) => {
                self.operations.push(Operation::GetCommands);
                0
            }
            (0 | 1, _) => {
                self.status = ERR_UNKNOWN;
                0
            }
            _ => self.write_block(block, data),
        }
    }

    fn set_pointer(&mut self, address: u32) -> u64 {
        self.operations.push(Operation::SetPointer(address));
        if let Some(status) = self.take_failure(Target::SetPointer) {
            self.status = status;
        } else if self.page_at(address).is_none() {
            self.status = ERR_TARGET;
        } else {
            self.pointer = address;
        }
        2
    }

    fn erase_page(&mut self, address: u32) -> u64 {
        self.operations.push(Operation::Erase(address));
        let Some(page) = self.page_at(address) else {
            self.status = ERR_TARGET;
            return 2;
        };
        let milliseconds = u64::from(page.size / 1024 * 8).max(8);
        if let Some(status) = self.take_failure(Target::Erase) {
            self.status = status;
        } else if self.has_fault(&Fault::ReadProtected) {
            self.status = ERR_VENDOR;
        } else if page.attributes & 0b010 == 0 {
            self.status = ERR_TARGET;
        } else if self.is_write_protected(&page) {
            // The device answers that it erased the page, and does nothing.
        } else if let Some(start) = self.offset(page.start) {
            let end = start.saturating_add(usize::try_from(page.size).unwrap_or(0));
            if let Some(bytes) = self
                .memory_mut()
                .and_then(|memory| memory.get_mut(start..end))
            {
                bytes.fill(0xff);
            }
        }
        milliseconds
    }

    fn mass_erase(&mut self) -> u64 {
        self.operations.push(Operation::MassErase);
        for memory in &mut self.memories {
            memory.fill(0xff);
        }
        1000
    }

    fn write_block(&mut self, block: u16, data: &[u8]) -> u64 {
        // AN3156: the address is `(block - 2) * wLength + pointer`, where `wLength` is the length
        // of this request, not the transfer size of the descriptor.
        let size = self.block_size(data.len());
        let address = u32::from(block.saturating_sub(2))
            .checked_mul(size)
            .and_then(|offset| self.pointer.checked_add(offset));
        let Some(address) = address else {
            self.status = ERR_TARGET;
            return 0;
        };
        self.operations.push(Operation::Write {
            address,
            length: data.len(),
        });
        if let Some(status) = self.take_failure(Target::Write) {
            self.status = status;
            return 5;
        }
        if self.has_fault(&Fault::ReadProtected) {
            self.status = ERR_VENDOR;
            return 5;
        }
        let Some(pages) = self.pages_in(address, data.len()) else {
            self.status = ERR_TARGET;
            return 5;
        };
        if pages.iter().any(|page| page.attributes & 0b100 == 0) {
            self.status = ERR_TARGET;
            return 5;
        }
        if pages.iter().any(|page| self.is_write_protected(page)) {
            // The device takes the block, reports no error and writes nothing.
            return 5;
        }
        let Some(start) = self.offset(address) else {
            self.status = ERR_TARGET;
            return 5;
        };
        let Some(target) = self
            .memory_mut()
            .and_then(|memory| memory.get_mut(start..start.saturating_add(data.len())))
        else {
            self.status = ERR_WRITE;
            return 5;
        };
        // Flash programming clears bits. The bootloader reads the data back.
        let mut verified = true;
        for (byte, new) in target.iter_mut().zip(data) {
            *byte &= *new;
            verified &= *byte == *new;
        }
        if !verified {
            self.status = ERR_VERIFY;
        }
        5
    }

    /// `DFU_UPLOAD` of a DfuSe device.
    pub(super) fn dfuse_upload(
        &mut self,
        block: u16,
        length: usize,
    ) -> Result<Vec<u8>, TransportError> {
        if block == 0 {
            return Ok(vec![GET_COMMANDS, SET_POINTER, ERASE, READ_UNPROTECT]
                .into_iter()
                .take(length)
                .collect());
        }
        if self.has_fault(&Fault::ReadProtected) {
            // The request stalls, and the status says why.
            return Err(self.stall_with(ERR_VENDOR));
        }
        if block == 1 {
            return Err(self.stall());
        }
        if !(MINIMUM_BLOCK..=MAXIMUM_BLOCK).contains(&length) {
            return Err(self.stall());
        }
        // The address uses the length of the request, as for a write.
        let size = self.block_size(length);
        let address = u32::from(block - 2)
            .checked_mul(size)
            .and_then(|offset| self.pointer.checked_add(offset));
        let readable = |page: &Page| page.attributes & 0b001 != 0;
        let (Some(address), Some(start)) = (address, address.and_then(|at| self.offset(at))) else {
            return Err(self.stall());
        };
        let count = length;
        let Some(page) = self.page_at(address).filter(readable) else {
            return Err(self.stall());
        };
        // A block stops at the end of the page, as a read of one page does.
        let available = usize::try_from(page.end() - address).unwrap_or(0);
        let end = start.saturating_add(count.min(available));
        match self
            .memories
            .get(usize::from(self.alternate))
            .and_then(|memory| memory.get(start..end))
        {
            Some(bytes) => Ok(bytes.to_vec()),
            None => Err(self.stall()),
        }
    }

    /// The zero-length download: the device resets and jumps to the address pointer. The status
    /// request that follows fails, because the device left, unless the fault asks for an answer.
    pub(super) fn leave(&mut self) -> Result<Vec<u8>, TransportError> {
        self.operations.push(Operation::Leave {
            address: self.pointer,
        });
        let answer = self.has_fault(&Fault::AnswerBeforeLeaving).then(|| {
            self.state = MANIFEST;
            self.status_bytes(50)
        });
        self.start_application();
        answer.ok_or(TransportError::Disconnected)
    }
}
