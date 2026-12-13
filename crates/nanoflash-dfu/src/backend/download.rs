//! The download of a DFU 1.1 device: blocks from number 0, an empty block to end the transfer,
//! and the manifestation. The device places the image itself.

use alloc::format;
use alloc::string::String;

use nanoflash_backend::backend::{Progress, ProgressEvent, Segment, Stage};
use nanoflash_backend::error::Error;
use nanoflash_layout::transport::{TransportError, UsbDevice};

use super::{Session, input_error};
use crate::request::{Budget, State, device_error, download, to_idle, wait_for};

/// Sends the image, ends the transfer and waits for the manifestation.
///
/// A device that is manifestation tolerant goes back to `dfuIDLE`. Another one waits for a bus
/// reset, or detaches by itself when `bitWillDetach` is set: then it may leave before it answers
/// the last status request.
pub async fn download_image<D: UsbDevice>(
    device: &mut D,
    session: &Session,
    segment: &Segment<'_>,
    progress: &mut dyn Progress,
) -> Result<(), Error> {
    let (interface, functional) = (session.interface, session.functional);
    let transfer = usize::from(functional.transfer_size).max(1);
    to_idle(device, interface).await?;
    let total = u64::try_from(segment.data.len()).unwrap_or(u64::MAX);
    let mut done = 0u64;
    let mut blocks = 0usize;
    for (index, chunk) in segment.data.chunks(transfer).enumerate() {
        // The specification lets the block number wrap, and a device may take it. The engine
        // refuses the image instead: no device that this crate knows needs it.
        let block = u16::try_from(index).map_err(|_| {
            input_error(format!(
                "the image \"{}\" needs more than 65536 blocks of {transfer} bytes, which the device cannot take",
                segment.label
            ))
        })?;
        download(device, interface, block, chunk).await?;
        let what = || format!("writing block {block}");
        wait_for(
            device,
            interface,
            &[State::DownloadIdle],
            Budget::BLOCK,
            &what,
        )
        .await?;
        blocks = index.saturating_add(1);
        done = done.saturating_add(u64::try_from(chunk.len()).unwrap_or(u64::MAX));
        progress.report(ProgressEvent {
            stage: Stage::Writing,
            offset: segment.offset,
            done,
            total,
        });
    }
    download(device, interface, u16::try_from(blocks).unwrap_or(0), &[]).await?;
    let what = || String::from("waiting for the manifestation");
    if functional.manifestation_tolerant() {
        wait_for(
            device,
            interface,
            &[State::Idle],
            Budget::MANIFESTATION,
            &what,
        )
        .await?;
        return Ok(());
    }
    match wait_for(
        device,
        interface,
        &[State::ManifestWaitReset],
        Budget::MANIFESTATION,
        &what,
    )
    .await
    {
        Ok(_) => Ok(()),
        // A device that is not manifestation tolerant may not answer in `dfuMANIFEST`: it
        // manifests, then waits for a bus reset, or detaches itself. A timeout or a disconnect
        // is no failure, and `leave` sends the bus reset. A stall is an answer: the device refuses.
        Err(Error::Transport {
            error: TransportError::Disconnected | TransportError::Io { .. },
            ..
        }) => Ok(()),
        Err(error) => Err(error),
    }
}

/// Starts the new firmware: a bus reset, unless the device resets by itself. A device that is not
/// manifestation tolerant and has `bitWillDetach` resets by itself after a download only: without
/// one it waits for the bus reset like any other.
pub async fn leave<D: UsbDevice>(device: &mut D, session: &Session) -> Result<(), Error> {
    let functional = session.functional;
    if session.downloaded && !functional.manifestation_tolerant() && functional.will_detach() {
        return Ok(());
    }
    device.reset().await.map_err(|error| {
        device_error(format!(
            "the host cannot reset the bus ({error}): unplug the board and plug it in again to start the application"
        ))
    })
}
