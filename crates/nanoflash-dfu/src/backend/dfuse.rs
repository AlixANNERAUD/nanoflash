//! The commands of DfuSe, which a device takes as a `DFU_DNLOAD` with block number 0, and the
//! blocks of data, which start at block number 2.
//!
//! The address of a block is the address pointer plus `(block - 2)` times the length of the request
//! (AN3156), not the transfer size of the descriptor. A block shorter than the transfer size
//! therefore gets a new address pointer and the block number 2. A device takes 2 to 2048 bytes in a
//! block. After each request the host asks for the status until the device is idle again.

use alloc::format;

use nanoflash_backend::error::Error;
use nanoflash_layout::transport::UsbDevice;

use crate::request::{Budget, State, download, wait_for};

const SET_POINTER: u8 = 0x21;
const ERASE: u8 = 0x41;
/// The number of the first block of data. The blocks 0 and 1 are for commands.
pub const FIRST_BLOCK: u16 = 2;
/// The fewest bytes that a device takes in one block of data.
pub const MINIMUM_BLOCK: usize = 2;

/// For a last block of one byte at `address`: the address from which to read `MINIMUM_BLOCK`
/// bytes, and the index of the wanted byte among them. The byte after it is the neighbour, when
/// its page can be read (`next_readable`). Otherwise the byte before it is: the page of the last
/// byte holds at least 2 bytes, so the byte before it is in the same page.
pub fn read_pair(address: u64, next_readable: bool) -> (u64, usize) {
    if next_readable {
        (address, 0)
    } else {
        (address.saturating_sub(1), 1)
    }
}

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

/// Sets the address pointer to `address`.
pub async fn set_pointer<D: UsbDevice>(
    device: &mut D,
    interface: u8,
    address: u64,
) -> Result<(), Error> {
    let what = || format!("setting the address pointer to 0x{address:08x}");
    command(
        device,
        interface,
        SET_POINTER,
        address,
        Budget::BLOCK,
        &what,
    )
    .await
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

/// Writes `data` as block number `block`, at the address pointer plus `(block - 2)` blocks.
pub async fn write_block<D: UsbDevice>(
    device: &mut D,
    interface: u8,
    block: u16,
    address: u64,
    data: &[u8],
) -> Result<(), Error> {
    download(device, interface, block, data).await?;
    let what = || format!("writing block {block} at 0x{address:08x}");
    wait_for(
        device,
        interface,
        &[State::DownloadIdle],
        Budget::BLOCK,
        &what,
    )
    .await?;
    Ok(())
}
