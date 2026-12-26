// Requests, status codes and states from the USB-IF "Device Firmware Upgrade 1.1" specification
// (chapter 6) and from observing dfu-util (GPL-2.0-or-later) and dfu-core; behaviour references
// only, no code is taken from any of them.

//! The requests of DFU, the decoding of `DFU_GETSTATUS` and the bounded waits that follow a
//! download.
//!
//! A device tells in `bwPollTimeout` how long the host waits before the next `DFU_GETSTATUS`. The
//! field has 24 bits, so a broken device can ask for 4.6 hours. Every wait here is the smaller of
//! what the device asks, [`MAXIMUM_POLL`] and what is left of the [`Budget`] of the operation.

use alloc::format;
use alloc::string::String;

use nanoflash_backend::error::{Error, ErrorClass};
use nanoflash_layout::transport::{
    ControlRequest, Duration, Recipient, RequestKind, TransportError, UsbDevice,
};

/// The timeout of one control transfer.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// The longest sleep between two `DFU_GETSTATUS`, whatever `bwPollTimeout` says.
pub const MAXIMUM_POLL: Duration = Duration::from_secs(5);
/// The shortest sleep while the device is busy: a device that says 0 is asked again after it.
pub const MINIMUM_POLL: Duration = Duration::from_millis(5);

const DETACH: u8 = 0;
const DOWNLOAD: u8 = 1;
const UPLOAD: u8 = 2;
const GET_STATUS: u8 = 3;
const CLEAR_STATUS: u8 = 4;
const ABORT: u8 = 6;

/// How long an operation may wait for a device that is busy: the sum of its sleeps.
///
/// The time bounds the number of status requests too, because a sleep is never under
/// [`MINIMUM_POLL`]. A count of requests would cut the time of a device that reports 0 ms while it
/// works: an erase of a sector of 128 KiB takes 1 to 4 seconds on an STM32F4.
///
/// The values are above the worst times that the system bootloaders of the STM32 chips need.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    /// The total time to sleep.
    pub time: Duration,
}

impl Budget {
    /// One block of a download, and one DfuSe command that is not an erase.
    pub const BLOCK: Budget = Budget {
        time: Duration::from_secs(2),
    };
    /// The erase of one page of a DfuSe device.
    pub const ERASE: Budget = Budget {
        time: Duration::from_secs(30),
    };
    /// The manifestation of a firmware after the last block.
    pub const MANIFESTATION: Budget = Budget {
        time: Duration::from_secs(10),
    };
}

/// `bStatus`: the status that a device reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Status {
    /// No error.
    Ok,
    /// The firmware is not for this device.
    Target,
    /// The firmware fails a check of the device.
    File,
    /// The device cannot write its memory.
    Write,
    /// The device cannot erase its memory.
    Erase,
    /// The erase check failed: the memory is not blank.
    CheckErased,
    /// The device cannot program its memory.
    Program,
    /// The memory does not hold what was written.
    Verify,
    /// The device cannot address that memory.
    Address,
    /// The device got the end of the download before the firmware was complete.
    NotDone,
    /// The firmware of the device is corrupt.
    Firmware,
    /// A vendor-specific error.
    Vendor,
    /// The device left because of a bus reset.
    UsbReset,
    /// The device left because of a power-on reset.
    PowerOnReset,
    /// An unknown error.
    Unknown,
    /// The device stalled a request that it could not accept in its state.
    StalledPacket,
    /// A code that DFU does not define. A device in `dfuERROR` may report one, and the host can
    /// still clear the error.
    Other(u8),
}

impl Status {
    fn from_code(code: u8) -> Option<Status> {
        Some(match code {
            0x00 => Status::Ok,
            0x01 => Status::Target,
            0x02 => Status::File,
            0x03 => Status::Write,
            0x04 => Status::Erase,
            0x05 => Status::CheckErased,
            0x06 => Status::Program,
            0x07 => Status::Verify,
            0x08 => Status::Address,
            0x09 => Status::NotDone,
            0x0a => Status::Firmware,
            0x0b => Status::Vendor,
            0x0c => Status::UsbReset,
            0x0d => Status::PowerOnReset,
            0x0e => Status::Unknown,
            0x0f => Status::StalledPacket,
            _ => return None,
        })
    }

    /// The name of the status in the DFU specification, such as `errVERIFY`, with what it means.
    pub fn description(&self) -> String {
        if let Status::Other(code) = self {
            return format!("the status 0x{code:02x}, which DFU does not define");
        }
        String::from(match self {
            Status::Ok => "OK",
            Status::Target => "errTARGET (the file is not for this device)",
            Status::File => "errFILE (the file fails a check of the device)",
            Status::Write => "errWRITE (the device cannot write its memory)",
            Status::Erase => "errERASE (the device cannot erase its memory)",
            Status::CheckErased => "errCHECK_ERASED (the memory is not blank)",
            Status::Program => "errPROG (the device cannot program its memory)",
            Status::Verify => "errVERIFY (the memory does not hold what was written)",
            Status::Address => "errADDRESS (the device cannot address that memory)",
            Status::NotDone => "errNOTDONE (the download ended before the file was complete)",
            Status::Firmware => "errFIRMWARE (the firmware of the device is corrupt)",
            Status::Vendor => "errVENDOR (a vendor-specific error)",
            Status::UsbReset => "errUSBR (the device left after a bus reset)",
            Status::PowerOnReset => "errPOR (the device left after a power-on reset)",
            Status::Unknown => "errUNKNOWN",
            Status::StalledPacket => "errSTALLEDPKT (the device stalled a request)",
            Status::Other(_) => "",
        })
    }
}

/// `bState`: the state of the DFU state machine of the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum State {
    /// `appIDLE`: the application runs and waits for a detach request.
    AppIdle,
    /// `appDETACH`: the application waits for a bus reset.
    AppDetach,
    /// `dfuIDLE`: the DFU mode waits for a request.
    Idle,
    /// `dfuDNLOAD-SYNC`: the device has a block and waits for the next status request.
    DownloadSync,
    /// `dfuDNBUSY`: the device writes a block.
    DownloadBusy,
    /// `dfuDNLOAD-IDLE`: the device waits for the next block.
    DownloadIdle,
    /// `dfuMANIFEST-SYNC`: the download ended, and the device waits for the next status request.
    ManifestSync,
    /// `dfuMANIFEST`: the device manifests the firmware.
    Manifest,
    /// `dfuMANIFEST-WAIT-RESET`: the device waits for a bus reset.
    ManifestWaitReset,
    /// `dfuUPLOAD-IDLE`: the device sends blocks.
    UploadIdle,
    /// `dfuERROR`: an error happened. A clear status request ends it.
    Error,
}

impl State {
    fn from_code(code: u8) -> Option<State> {
        Some(match code {
            0 => State::AppIdle,
            1 => State::AppDetach,
            2 => State::Idle,
            3 => State::DownloadSync,
            4 => State::DownloadBusy,
            5 => State::DownloadIdle,
            6 => State::ManifestSync,
            7 => State::Manifest,
            8 => State::ManifestWaitReset,
            9 => State::UploadIdle,
            10 => State::Error,
            _ => return None,
        })
    }

    /// The name of the state in the DFU specification, such as `dfuDNBUSY`.
    pub fn name(&self) -> &'static str {
        match self {
            State::AppIdle => "appIDLE",
            State::AppDetach => "appDETACH",
            State::Idle => "dfuIDLE",
            State::DownloadSync => "dfuDNLOAD-SYNC",
            State::DownloadBusy => "dfuDNBUSY",
            State::DownloadIdle => "dfuDNLOAD-IDLE",
            State::ManifestSync => "dfuMANIFEST-SYNC",
            State::Manifest => "dfuMANIFEST",
            State::ManifestWaitReset => "dfuMANIFEST-WAIT-RESET",
            State::UploadIdle => "dfuUPLOAD-IDLE",
            State::Error => "dfuERROR",
        }
    }

    /// Whether the device works and the host must ask again after the poll timeout.
    fn is_busy(&self) -> bool {
        matches!(
            self,
            State::DownloadSync | State::DownloadBusy | State::ManifestSync | State::Manifest
        )
    }
}

/// The answer to `DFU_GETSTATUS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusReport {
    /// `bStatus`.
    pub status: Status,
    /// `bwPollTimeout`: the time in milliseconds that the host waits before the next request.
    pub poll_timeout: u32,
    /// `bState`.
    pub state: State,
}

/// An error of the DFU engine that the device or its answer causes.
pub fn device_error(message: String) -> Error {
    Error::Dfu {
        message,
        class: ErrorClass::Device,
    }
}

/// The error of a request that failed on the bus, with what was being done.
pub fn transport_error(error: TransportError, during: &str) -> Error {
    Error::from(error).during(|| String::from(during))
}

fn control(request: u8, value: u16, interface: u8) -> ControlRequest {
    ControlRequest {
        kind: RequestKind::Class,
        recipient: Recipient::Interface,
        request,
        value,
        index: u16::from(interface),
    }
}

/// Sends `DFU_GETSTATUS` and decodes the answer. A device that sends another length than 6 bytes,
/// or a code that DFU does not define, gives an error.
pub async fn get_status<D: UsbDevice>(
    device: &mut D,
    interface: u8,
) -> Result<StatusReport, Error> {
    let mut buffer = [0u8; 6];
    let length = device
        .control_in(
            control(GET_STATUS, 0, interface),
            &mut buffer,
            REQUEST_TIMEOUT,
        )
        .await
        .map_err(|error| transport_error(error, "reading the DFU status"))?;
    if length != buffer.len() {
        return Err(device_error(format!(
            "the device answered DFU_GETSTATUS with {length} bytes instead of 6"
        )));
    }
    let [status, low, middle, high, state, _string_index] = buffer;
    let state = State::from_code(state).ok_or_else(|| {
        device_error(format!(
            "the device reports the unknown DFU state 0x{state:02x}"
        ))
    })?;
    // The state comes first: a device in `dfuERROR` with a status of its vendor can be cleared.
    let status = match Status::from_code(status) {
        Some(status) => status,
        None if state == State::Error => Status::Other(status),
        None => {
            return Err(device_error(format!(
                "the device reports the unknown DFU status 0x{status:02x}"
            )));
        }
    };
    Ok(StatusReport {
        status,
        poll_timeout: u32::from_le_bytes([low, middle, high, 0]),
        state,
    })
}

/// Sends `DFU_DNLOAD` with block number `block` and `data`. An empty `data` ends the download.
pub async fn download<D: UsbDevice>(
    device: &mut D,
    interface: u8,
    block: u16,
    data: &[u8],
) -> Result<(), Error> {
    device
        .control_out(control(DOWNLOAD, block, interface), data, REQUEST_TIMEOUT)
        .await
        .map_err(|error| transport_error(error, "sending DFU_DNLOAD"))
}

/// Sends `DFU_UPLOAD` with block number `block`, and returns the number of bytes that the device
/// sent. The length of `buffer` is the length of the request.
pub async fn upload<D: UsbDevice>(
    device: &mut D,
    interface: u8,
    block: u16,
    buffer: &mut [u8],
) -> Result<usize, Error> {
    device
        .control_in(control(UPLOAD, block, interface), buffer, REQUEST_TIMEOUT)
        .await
        .map_err(|error| transport_error(error, "sending DFU_UPLOAD"))
}

/// Sends `DFU_CLRSTATUS`: the device leaves `dfuERROR` for `dfuIDLE`.
pub async fn clear_status<D: UsbDevice>(device: &mut D, interface: u8) -> Result<(), Error> {
    device
        .control_out(control(CLEAR_STATUS, 0, interface), &[], REQUEST_TIMEOUT)
        .await
        .map_err(|error| transport_error(error, "sending DFU_CLRSTATUS"))
}

/// Sends `DFU_ABORT`: the device leaves a download or an upload for `dfuIDLE`.
pub async fn abort<D: UsbDevice>(device: &mut D, interface: u8) -> Result<(), Error> {
    device
        .control_out(control(ABORT, 0, interface), &[], REQUEST_TIMEOUT)
        .await
        .map_err(|error| transport_error(error, "sending DFU_ABORT"))
}

/// Sends `DFU_DETACH` to the run-time interface of an application. The device waits `timeout`
/// milliseconds for a bus reset, or detaches by itself.
pub async fn detach<D: UsbDevice>(
    device: &mut D,
    interface: u8,
    timeout: u16,
) -> Result<(), Error> {
    device
        .control_out(control(DETACH, timeout, interface), &[], REQUEST_TIMEOUT)
        .await
        .map_err(|error| transport_error(error, "sending DFU_DETACH"))
}

/// The time to sleep after a status that says `poll_timeout` milliseconds: not under
/// [`MINIMUM_POLL`], not over [`MAXIMUM_POLL`], and not over what is left of the budget.
fn poll_sleep(poll_timeout: u32, left: Duration) -> Duration {
    Duration::from_millis(u64::from(poll_timeout))
        .max(MINIMUM_POLL)
        .min(MAXIMUM_POLL)
        .min(left)
}

/// The number of status requests that a device may stall while it is busy.
const BUSY_STALLS: u8 = 3;

/// Asks for the status until the device is in one of the `expected` states. `what` says what the
/// device was doing, for the messages.
///
/// A device that reports an error, or a state that cannot follow a request, gives an error. So
/// does a device that is still busy after the `budget`: its sleeps add up to `budget.time`.
///
/// Some devices (the STM32L4) stall the status request while they write or erase, and go on when
/// they end. A stall counts as a busy answer, at most `BUSY_STALLS` times in a row, when the last
/// answer was busy with a poll timeout above 0.
pub async fn wait_for<D: UsbDevice>(
    device: &mut D,
    interface: u8,
    expected: &[State],
    budget: Budget,
    what: &dyn Fn() -> String,
) -> Result<StatusReport, Error> {
    wait_for_with_status(device, interface, expected, Status::Ok, budget, what).await
}

/// Like [`wait_for`], but the device may also report `busy_status` while it works. That status
/// is accepted only in a busy state: a device in an expected state still needs `OK`.
///
/// The FLIP backend accepts `errNOTDONE` during an erase. This is an assumption that nobody
/// checked on a board: doc7618 section 4.9.2 gives only `OK` and `errWRITE` after an erase.
pub async fn wait_for_with_status<D: UsbDevice>(
    device: &mut D,
    interface: u8,
    expected: &[State],
    busy_status: Status,
    budget: Budget,
    what: &dyn Fn() -> String,
) -> Result<StatusReport, Error> {
    let mut left = budget.time;
    let (mut polls, mut stalls, mut last_timeout) = (0u32, 0u8, 0u32);
    loop {
        polls = polls.saturating_add(1);
        let report = match get_status(device, interface).await {
            Ok(report) => report,
            Err(Error::Transport {
                error: TransportError::Stall,
                ..
            }) if last_timeout > 0 && stalls < BUSY_STALLS => {
                stalls = stalls.saturating_add(1);
                let sleep = poll_sleep(last_timeout, left);
                if sleep.is_zero() {
                    return Err(busy_error(budget, left, polls, what));
                }
                device.sleep(sleep).await;
                left = left.saturating_sub(sleep);
                continue;
            }
            Err(error) => return Err(error),
        };
        stalls = 0;
        if report.status != Status::Ok && report.status != busy_status {
            return Err(device_error(format!(
                "the device reported {} while {}",
                report.status.description(),
                what()
            )));
        }
        if report.status == Status::Ok && expected.contains(&report.state) {
            return Ok(report);
        }
        if !report.state.is_busy() {
            return Err(device_error(format!(
                "the device is in the state {} while {}",
                report.state.name(),
                what()
            )));
        }
        last_timeout = report.poll_timeout;
        let sleep = poll_sleep(report.poll_timeout, left);
        if sleep.is_zero() {
            return Err(busy_error(budget, left, polls, what));
        }
        device.sleep(sleep).await;
        left = left.saturating_sub(sleep);
    }
}

fn busy_error(budget: Budget, left: Duration, polls: u32, what: &dyn Fn() -> String) -> Error {
    device_error(format!(
        "the device stayed busy for {} ms and {polls} requests while {}",
        budget.time.saturating_sub(left).as_millis(),
        what()
    ))
}

/// The number of attempts that [`to_idle`] makes.
const IDLE_ATTEMPTS: u8 = 3;

/// Brings the device to `dfuIDLE` before an operation: it clears an error and aborts a download
/// or an upload that a former session left open.
///
/// A device in a run-time state, or one that waits for a bus reset, gives an error: the host must
/// detach or reset it first.
///
/// An error state and `dfuIDLE` with an error status get `DFU_CLRSTATUS`. The Arduino bootloader
/// changes only the status on `DFU_CLRSTATUS` and only the state on `DFU_ABORT`, so a device that
/// stays in `dfuERROR` with the status `OK` also gets `DFU_ABORT`. A DFU 1.1 device goes to
/// `dfuIDLE` on the first request and never gets it.
pub async fn to_idle<D: UsbDevice>(device: &mut D, interface: u8) -> Result<(), Error> {
    for attempt in 0..=IDLE_ATTEMPTS {
        let report = get_status(device, interface).await?;
        match report.state {
            State::Idle if report.status == Status::Ok => return Ok(()),
            State::AppIdle | State::AppDetach | State::ManifestWaitReset => {
                return Err(device_error(format!(
                    "the device is in the state {}, not in the DFU mode: detach or reset it",
                    report.state.name()
                )));
            }
            _ if attempt == IDLE_ATTEMPTS => break,
            State::Error | State::Idle => {
                match clear_status(device, interface).await {
                    // DFU 1.1 allows the request only in `dfuERROR`: the next attempt clears it.
                    Err(Error::Transport {
                        error: TransportError::Stall,
                        ..
                    }) if report.state == State::Idle => continue,
                    result => result?,
                }
                // The Arduino bootloader clears only the status: the state needs `DFU_ABORT`.
                if report.state == State::Error && report.status == Status::Ok {
                    abort(device, interface).await?;
                }
            }
            State::DownloadIdle | State::UploadIdle => abort(device, interface).await?,
            _ => {
                let sleep = poll_sleep(report.poll_timeout, Budget::BLOCK.time);
                device.sleep(sleep).await;
            }
        }
    }
    Err(device_error(format!(
        "the device did not reach dfuIDLE after {IDLE_ATTEMPTS} attempts"
    )))
}

#[cfg(test)]
mod tests;
