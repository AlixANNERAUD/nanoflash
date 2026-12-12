//! The USB drive of a UF2 bootloader, as the flash code sees it.
//!
//! A host mounts the drive as a directory (a native provider reads and writes files in it). A
//! browser can reach a directory through the File System Access API, which this version does not
//! use. The traits hide the difference, so that the flash code is the same and a test can use a
//! drive in memory.

use alloc::string::String;
use alloc::vec::Vec;

use nanoflash_layout::transport::Duration;

use crate::error::Uf2Error;

/// One UF2 drive.
// Futures are not Send: browser APIs are single-threaded
// (docs/src/explanation/design-decisions.md, Constraints).
#[allow(async_fn_in_trait)]
pub trait Volume {
    /// The name of the volume for messages, such as its path.
    fn name(&self) -> String;

    /// Reads the file `name` (without regard to the case of the letters), at most `limit` bytes of
    /// it. `None` when the file is not there.
    async fn read_file(&mut self, name: &str, limit: usize) -> Result<Option<Vec<u8>>, Uf2Error>;

    /// Writes the file `name` and flushes it to the drive. `progress` receives the number of
    /// bytes that are written so far, from time to time.
    ///
    /// The bootloader restarts when it has the last block, so the drive can go away before the
    /// call returns. Only an error of the flush, after every byte was handed over, can mean that
    /// the bootloader took the whole file: the call reports it as [`Uf2Error::Flush`]. Every
    /// other error (the file cannot be created, a write fails) means that the bootloader did not
    /// get the whole file, even when the drive is gone. The caller checks [`Volume::is_present`]
    /// after a flush error.
    async fn write_file(
        &mut self,
        name: &str,
        bytes: &[u8],
        progress: &mut dyn FnMut(usize),
    ) -> Result<(), Uf2Error>;

    /// Whether the drive is still there.
    async fn is_present(&mut self) -> bool;

    /// Waits for `duration`.
    async fn sleep(&mut self, duration: Duration);
}

/// Finds a UF2 drive, which appears after a reset or after the user presses a button.
// Futures are not Send: browser APIs are single-threaded
// (docs/src/explanation/design-decisions.md, Constraints).
#[allow(async_fn_in_trait)]
pub trait VolumeProvider {
    /// The kind of volume that this provider finds.
    type Volume: Volume;

    /// Finds the only drive that has the file `INFO_UF2.TXT`, waiting up to `timeout` for it to
    /// appear. Several drives are an error that names them: the caller must say which one.
    async fn find(&mut self, timeout: Duration) -> Result<Self::Volume, Uf2Error>;
}
