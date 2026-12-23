//! The check that the flash does not repeat itself before the end of what a session writes.
//!
//! The boot ROM does not tell the size of the flash chip, and a chip ignores the address bits that
//! it does not have: on a chip of 2 MiB, the offset 2 MiB is the offset 0 again. A layout that is
//! larger than the chip would thus erase and write the start of the flash. The check reads the
//! flash and compares it with itself, as picotool does to guess the size.

use alloc::format;

use nanoflash_backend::backend::Progress;
use nanoflash_backend::error::Error;
use nanoflash_layout::transport::UsbDevice;

use super::PicobootBackend;
use super::flash::{CHIP_SELECT, SECTOR, input_error};
use crate::command::NOT_PERMITTED;

/// The smallest size that the check tries.
const SMALLEST_CHIP: u64 = 0x1_0000;
/// The sectors that the check compares for one size, at equal distances.
const SAMPLES: u64 = 16;

/// What the comparison of the flash with itself says about one size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Repeat {
    /// The flash differs: the chip is larger than the size.
    No,
    /// Each sector that was compared is the same, and each holds one repeated byte, as an erased
    /// flash does: this says nothing.
    Blank,
    /// Each sector that was compared is the same.
    Yes,
}

impl<D: UsbDevice> PicobootBackend<D> {
    /// Refuses a flash that repeats itself before `end`, the end of what the session erases and
    /// writes; `layout_size` is the size of the flash in the layout, for the message. It reads
    /// only.
    ///
    /// For each power of two from 64 KiB and below `end`, the check compares 16 sectors with the
    /// sectors one such size further. The flash repeats itself when they are the same for a size
    /// and for each larger power of two in the 16 MiB of the chip select. A flash whose
    /// compared sectors each hold one repeated byte, as an erased flash does, cannot show it. A chip
    /// whose two halves hold the same data looks like a chip of half its size. A chip that does not
    /// permit the reads is not checked: `progress` gets a message.
    pub async fn check_repeat(
        &mut self,
        end: u64,
        layout_size: Option<u64>,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        match self.repeat_before(end).await {
            Ok(None) => Ok(()),
            Ok(Some(size)) => {
                let layout = match layout_size {
                    Some(layout) => format!("the layout gives a flash of {} KiB", layout / 1024),
                    None => format!("the images end at 0x{end:x}"),
                };
                Err(input_error(format!(
                    "{layout}, but the flash of the chip repeats itself every {} KiB (0x{size:x}): the chip is smaller, and a write after its end would replace its start. Nothing was erased. Set the size of the chip in the section [flash] of the layout. If the chip is larger, its parts hold the same data: erase it, then try again",
                    size / 1024
                )))
            }
            Err(_) if self.last_status() == NOT_PERMITTED => {
                progress.message(
                    "the chip does not permit a read of its whole flash: could not check that the flash is as large as the layout says",
                );
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    /// The smallest size below `end` at which the flash repeats itself.
    async fn repeat_before(&mut self, end: u64) -> Result<Option<u64>, Error> {
        let limit = self.limit.min(CHIP_SELECT);
        let mut size = SMALLEST_CHIP;
        while size < end.min(limit) {
            let spacing = size / SAMPLES;
            if self.repeats_at(size, spacing).await? == Repeat::Yes {
                // A smaller chip repeats at each larger power of two as well. Two slots with the
                // same image do not. The sectors stay the same for each larger size: the other
                // sectors could all be erased, which would hide the repeat.
                let mut larger = size * 2;
                while larger < limit && self.repeats_at(larger, spacing).await? == Repeat::Yes {
                    larger *= 2;
                }
                if larger >= limit {
                    return Ok(Some(size));
                }
            }
            size *= 2;
        }
        Ok(None)
    }

    /// Compares `SAMPLES` sectors at the start of the flash, one each `spacing` bytes, with those
    /// `size` bytes further.
    async fn repeats_at(&mut self, size: u64, spacing: u64) -> Result<Repeat, Error> {
        let mut result = Repeat::Blank;
        for sample in 0..SAMPLES {
            let offset = sample * spacing;
            let mut first = [0u8; SECTOR as usize];
            let mut second = [0u8; SECTOR as usize];
            self.read_into(offset, &mut first).await?;
            self.read_into(size + offset, &mut second).await?;
            if first != second {
                return Ok(Repeat::No);
            }
            if first.iter().any(|byte| *byte != first[0]) {
                result = Repeat::Yes;
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests;
