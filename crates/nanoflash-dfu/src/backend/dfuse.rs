//! The commands of DfuSe, which a device takes as a `DFU_DNLOAD` with block number 0. After each
//! request the host asks for the status until the device is idle again.

use alloc::format;

use nanoflash_backend::error::Error;
use nanoflash_layout::transport::UsbDevice;

use crate::request::{Budget, State, download, wait_for};

const ERASE: u8 = 0x41;

/// The 32-bit address of a DfuSe command, from the 64-bit address that the layout holds.
fn word(address: u64) -> Result<[u8; 4], Error> {
    u32::try_from(address).map(u32::to_le_bytes).map_err(|_| {
        crate::request::device_error(format!("the address 0x{address:x} is above 32 bits"))
    })
}

async fn command<D: UsbDevice>(
    device: &mut D,
    interface: u8,
    code: u8,
    address: u64,
    budget: Budget,
    what: &dyn Fn() -> alloc::string::String,
) -> Result<(), Error> {
    let [a, b, c, d] = word(address)?;
    download(device, interface, 0, &[code, a, b, c, d]).await?;
    wait_for(device, interface, &[State::DownloadIdle], budget, what).await?;
    Ok(())
}

/// Erases the page that holds `address`. The command with no address erases every page: this
/// crate never sends it.
pub async fn erase_page<D: UsbDevice>(
    device: &mut D,
    interface: u8,
    address: u64,
) -> Result<(), Error> {
    let what = || format!("erasing the page at 0x{address:08x}");
    command(device, interface, ERASE, address, Budget::ERASE, &what).await
}
