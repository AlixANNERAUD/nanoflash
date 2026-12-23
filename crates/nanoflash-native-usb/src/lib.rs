//! The USB transport of the host, over the `nusb` crate.
//!
//! These calls block: a transfer waits for its timeout and sleeping parks the thread. That is
//! harmless on the command line's single-threaded executor. A library user in a multi-threaded
//! runtime runs the flashing on a dedicated thread.
//!
//! What the host needs before a device opens:
//!
//! - Linux: write access to the device node in `/dev/bus/usb`. A udev rule that gives the user
//!   access to the vendor and the product of the board does this.
//! - Windows: the device or its interface must use the WinUSB driver. Install it once with a tool
//!   such as Zadig. A device that has several interfaces (a composite device) needs the driver on
//!   the interface that a request goes to: to detach a DFU application, that is its DFU run-time
//!   interface. A control transfer needs a claimed interface. A request to an interface claims
//!   the interface `index & 0xff` when none is claimed yet, without selecting an alternate
//!   setting, and `select_interface` replaces that claim. Only `GET_DESCRIPTOR` needs no claim:
//!   the operating system gives that read its own timeout and ignores the timeout of the call.
//!   `reset` is not possible: a caller that needs a bus reset asks the user to unplug the device
//!   and plug it in again.
//! - macOS: nothing.
//!
//! Another driver or program that holds an interface makes `select_interface` fail. This crate
//! never detaches a driver.
//!
//! A bulk transfer goes to an endpoint of the interface that `select_interface` claimed. A
//! transfer that does not end within its timeout is cancelled. The call then waits for the
//! cancellation, at most 5 seconds.

#![forbid(unsafe_code)]

use std::time::Instant;

use nusb::transfer::{
    Buffer, Bulk, Completion, ControlIn, ControlOut, ControlType, EndpointDirection, In, Out,
    Recipient as NusbRecipient, TransferError,
};
use nusb::{Endpoint, ErrorKind, MaybeFuture};
use serde::Serialize;

use nanoflash_layout::transport::{
    ControlRequest, Duration, Recipient, RequestKind, TransportError, UsbDevice, UsbFilter,
    UsbIdentity, UsbInterface, UsbProvider, check_bulk_length, check_control_length,
    needs_set_interface,
};

/// How often the provider looks for a device that has not appeared yet.
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// The standard request `GET_DESCRIPTOR`.
const GET_DESCRIPTOR: u8 = 0x06;

/// How many times the call waits one second for a bulk transfer that it cancelled.
const CANCEL_WAITS: u32 = 5;

/// A USB device found on the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UsbDeviceInformation {
    /// The vendor, the product and the serial number.
    pub identity: UsbIdentity,
    /// The product name the device reports, when it does.
    pub product: Option<String>,
    /// The bus of the device.
    pub bus: String,
    /// The address of the device on its bus.
    pub address: u8,
}

/// A USB device of the host.
pub struct NativeUsbDevice {
    device: nusb::Device,
    /// The interface that `select_interface` claimed.
    interface: Option<nusb::Interface>,
    identity: UsbIdentity,
}

/// Finds USB devices of the host by their identity.
#[derive(Default)]
pub struct NativeUsbProvider;

fn identity_of(information: &nusb::DeviceInfo) -> UsbIdentity {
    UsbIdentity {
        vendor: information.vendor_id(),
        product: information.product_id(),
        serial_number: information.serial_number().map(str::to_string),
    }
}

/// Describes an error of `nusb` that is not a failed transfer. The kinds that a user can act on
/// get a hint.
fn classify(kind: ErrorKind, context: &str, message: &str) -> TransportError {
    let hint = match kind {
        ErrorKind::Disconnected => return TransportError::Disconnected,
        ErrorKind::PermissionDenied => {
            "permission denied (on Linux, a udev rule gives the user access)"
        }
        ErrorKind::Busy => "in use by a driver or a program",
        ErrorKind::Unsupported => "not supported (on Windows, the device needs the WinUSB driver)",
        _ => message,
    };
    TransportError::Io {
        message: format!("{context}: {hint}"),
    }
}

/// The error code that the operating system gives a stalled control request. `nusb` has no kind
/// for it when it selects an alternate setting, so the code tells. The Windows code 31 is
/// `ERROR_GEN_FAILURE`, a general failure: any general failure of `set_alt_setting` on Windows
/// becomes `Stall`, because the driver gives no more detail.
#[cfg(any(target_os = "linux", target_os = "android"))]
const STALL_CODE: u32 = 32;
#[cfg(target_os = "macos")]
const STALL_CODE: u32 = 0xe000_404f;
#[cfg(windows)]
const STALL_CODE: u32 = 31;
#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    windows
)))]
const STALL_CODE: u32 = u32::MAX;

/// Whether the error code of the operating system is a stall.
fn is_stall(code: Option<u32>, stall_code: u32) -> bool {
    code == Some(stall_code)
}

/// Describes the error of the selection of an alternate setting. A stall is `Stall`.
fn alternate_error(context: &str, error: &nusb::Error, stall_code: u32) -> TransportError {
    if is_stall(error.os_error(), stall_code) {
        return TransportError::Stall;
    }
    error_of(context, error)
}

/// Describes the error of a bus reset. Windows cannot reset a device at all, so the hint of
/// `classify` about the driver does not apply.
fn reset_error(kind: ErrorKind, windows: bool, message: &str) -> TransportError {
    let context = "cannot reset the device";
    if kind != ErrorKind::Unsupported {
        return classify(kind, context, message);
    }
    let reason = if windows {
        "a bus reset is not possible on Windows"
    } else {
        "the platform or the driver does not allow a bus reset"
    };
    TransportError::Io {
        message: format!("{context}: {reason}"),
    }
}

fn error_of(context: &str, error: &nusb::Error) -> TransportError {
    classify(error.kind(), context, &error.to_string())
}

fn transfer_error(error: TransferError) -> TransportError {
    match error {
        TransferError::Stall => TransportError::Stall,
        TransferError::Disconnected => TransportError::Disconnected,
        TransferError::Cancelled => TransportError::Io {
            message: "the transfer timed out or was cancelled".to_string(),
        },
        other => TransportError::Io {
            message: format!("the transfer failed: {other}"),
        },
    }
}

fn control_type(kind: RequestKind) -> ControlType {
    match kind {
        RequestKind::Standard => ControlType::Standard,
        RequestKind::Class => ControlType::Class,
        RequestKind::Vendor => ControlType::Vendor,
    }
}

fn recipient(recipient: Recipient) -> NusbRecipient {
    match recipient {
        Recipient::Device => NusbRecipient::Device,
        Recipient::Interface => NusbRecipient::Interface,
        Recipient::Endpoint => NusbRecipient::Endpoint,
        Recipient::Other => NusbRecipient::Other,
    }
}

fn request_in(request: ControlRequest, length: u16) -> ControlIn {
    ControlIn {
        control_type: control_type(request.kind),
        recipient: recipient(request.recipient),
        request: request.request,
        value: request.value,
        index: request.index,
        length,
    }
}

fn request_out(request: ControlRequest, data: &[u8]) -> ControlOut<'_> {
    ControlOut {
        control_type: control_type(request.kind),
        recipient: recipient(request.recipient),
        request: request.request,
        value: request.value,
        index: request.index,
        data,
    }
}

/// How a control transfer reaches the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    /// `Device::get_descriptor`, which Windows serves from the descriptors that it holds.
    Descriptor,
    /// The control endpoint of the claimed interface.
    Interface,
    /// Claim the interface that the request names, then the control endpoint of that interface.
    ClaimInterface,
    /// The control endpoint of the device.
    Device,
    /// Not possible: the platform needs a claimed interface, and the request names none.
    NeedsInterface,
}

/// Chooses the route of a request. Windows (`windows`) sends control transfers through a claimed
/// interface only, and reads descriptors through the device. A request to an interface claims that
/// interface when none is claimed.
fn route(request: &ControlRequest, device_to_host: bool, claimed: bool, windows: bool) -> Route {
    let descriptor = device_to_host
        && request.kind == RequestKind::Standard
        && request.recipient == Recipient::Device
        && request.request == GET_DESCRIPTOR;
    if windows && descriptor {
        Route::Descriptor
    } else if claimed {
        Route::Interface
    } else if windows && request.recipient == Recipient::Interface {
        Route::ClaimInterface
    } else if windows {
        Route::NeedsInterface
    } else {
        Route::Device
    }
}

/// The type and the index of the descriptor that `wValue` of `GET_DESCRIPTOR` names.
fn descriptor_parts(value: u16) -> (u8, u8) {
    let [descriptor_type, index] = value.to_be_bytes();
    (descriptor_type, index)
}

/// The interface number of a request to an interface: the low byte of `wIndex`.
fn interface_number(index: u16) -> u8 {
    let [low, _high] = index.to_le_bytes();
    low
}

/// The error for a request that needs a claimed interface and names none. It is not `Io`: a
/// caller takes `Io` for a request that the device dropped, such as `DFU_DETACH`.
fn needs_interface() -> TransportError {
    TransportError::Unsupported {
        message: "this platform sends control transfers through a claimed interface: select the \
                  interface first, or send a request to an interface"
            .to_string(),
    }
}

/// Describes the error of a claim for a request. The request did not leave the host, so the error
/// is not `Io`: a caller takes `Io` for a request that the device dropped, such as `DFU_DETACH`.
fn claim_error(kind: ErrorKind, context: &str, message: &str) -> TransportError {
    match classify(kind, context, message) {
        TransportError::Io { message } => TransportError::Unsupported { message },
        other => other,
    }
}

#[cfg(not(windows))]
fn device_in(
    device: &nusb::Device,
    request: ControlIn,
    timeout: Duration,
) -> Result<Vec<u8>, TransferError> {
    device.control_in(request, timeout).wait()
}

#[cfg(windows)]
fn device_in(
    _device: &nusb::Device,
    _request: ControlIn,
    _timeout: Duration,
) -> Result<Vec<u8>, TransferError> {
    // `route` never chooses the device on Windows.
    Err(TransferError::InvalidArgument)
}

#[cfg(not(windows))]
fn device_out(
    device: &nusb::Device,
    request: ControlOut<'_>,
    timeout: Duration,
) -> Result<(), TransferError> {
    device.control_out(request, timeout).wait()
}

#[cfg(windows)]
fn device_out(
    _device: &nusb::Device,
    _request: ControlOut<'_>,
    _timeout: Duration,
) -> Result<(), TransferError> {
    // `route` never chooses the device on Windows.
    Err(TransferError::InvalidArgument)
}

impl NativeUsbDevice {
    /// The route of `request`. A route that claims an interface claims the interface that the
    /// request names, without an alternate setting, and keeps it as the claimed interface.
    fn route_of(
        &mut self,
        request: &ControlRequest,
        device_to_host: bool,
    ) -> Result<Route, TransportError> {
        let chosen = route(
            request,
            device_to_host,
            self.interface.is_some(),
            cfg!(windows),
        );
        if chosen != Route::ClaimInterface {
            return Ok(chosen);
        }
        let number = interface_number(request.index);
        let claimed = self
            .device
            .claim_interface(number)
            .wait()
            .map_err(|error| {
                claim_error(
                    error.kind(),
                    &format!("cannot claim interface {number}"),
                    &error.to_string(),
                )
            })?;
        self.interface = Some(claimed);
        Ok(Route::Interface)
    }
}

/// The error of a bulk transfer before an interface was claimed.
fn needs_claimed_interface() -> TransportError {
    TransportError::Io {
        message: "a bulk transfer goes through a claimed interface: select the interface of the \
                  endpoint first"
            .to_string(),
    }
}

/// The length of the buffer of an IN transfer of `length` bytes: `nusb` asks for a multiple of
/// the largest packet of the endpoint, at least one packet. A zero-length packet needs a buffer
/// too.
fn in_length(length: usize, packet: usize) -> Option<usize> {
    let packet = packet.max(1);
    length.max(1).div_ceil(packet).checked_mul(packet)
}

/// Submits `buffer` on `endpoint` and waits for the transfer at most `timeout`. A transfer that
/// does not end in time is cancelled, and the call waits for the cancellation at most
/// `CANCEL_WAITS` seconds: a cancelled transfer completes with `TransferError::Cancelled`.
fn transfer<D: EndpointDirection>(
    endpoint: &mut Endpoint<Bulk, D>,
    buffer: Buffer,
    timeout: Duration,
) -> Result<Completion, TransportError> {
    endpoint.submit(buffer);
    if let Some(completion) = endpoint.wait_next_complete(timeout) {
        return Ok(completion);
    }
    endpoint.cancel_all();
    for _ in 0..CANCEL_WAITS {
        if let Some(completion) = endpoint.wait_next_complete(Duration::from_secs(1)) {
            return Ok(completion);
        }
    }
    Err(TransportError::Io {
        message: "the bulk transfer did not stop after it was cancelled".to_string(),
    })
}

/// Checks the bytes of an IN transfer: at most `wanted`.
fn check_received(received: usize, wanted: usize) -> Result<(), TransportError> {
    if received > wanted {
        return Err(TransportError::Io {
            message: format!("the device sent {received} bytes, more than the {wanted} asked"),
        });
    }
    Ok(())
}

/// Checks the bytes of an OUT transfer: all of `sent`.
fn check_sent(taken: usize, sent: usize) -> Result<(), TransportError> {
    if taken != sent {
        return Err(TransportError::Io {
            message: format!("the device took {taken} of the {sent} bytes of the transfer"),
        });
    }
    Ok(())
}

impl NativeUsbDevice {
    /// The claimed interface.
    fn claimed(&self) -> Result<&nusb::Interface, TransportError> {
        self.interface.as_ref().ok_or_else(needs_claimed_interface)
    }

    /// Opens the bulk endpoint `address` of the claimed interface.
    fn endpoint<D: EndpointDirection>(
        &self,
        address: u8,
    ) -> Result<Endpoint<Bulk, D>, TransportError> {
        self.claimed()?
            .endpoint::<Bulk, D>(address)
            .map_err(|error| error_of(&format!("cannot open the endpoint 0x{address:02x}"), &error))
    }
}

impl UsbDevice for NativeUsbDevice {
    async fn control_in(
        &mut self,
        request: ControlRequest,
        buffer: &mut [u8],
        timeout: Duration,
    ) -> Result<usize, TransportError> {
        let length = check_control_length(buffer.len())?;
        let data = match self.route_of(&request, true)? {
            Route::Descriptor => {
                let (descriptor_type, index) = descriptor_parts(request.value);
                self.device
                    .get_descriptor(descriptor_type, index, request.index, timeout)
                    .wait()
                    .map_err(|error| match error {
                        nusb::GetDescriptorError::Transfer(error) => transfer_error(error),
                        _ => TransportError::Io {
                            message: "the device gave an invalid descriptor".to_string(),
                        },
                    })?
            }
            Route::Interface => match &self.interface {
                Some(interface) => interface
                    .control_in(request_in(request, length), timeout)
                    .wait()
                    .map_err(transfer_error)?,
                None => return Err(needs_interface()),
            },
            Route::Device => device_in(&self.device, request_in(request, length), timeout)
                .map_err(transfer_error)?,
            Route::ClaimInterface | Route::NeedsInterface => return Err(needs_interface()),
        };
        // A device sends at most the length of the request. A descriptor read is the exception:
        // the host asks for more than the buffer holds.
        let count = data.len().min(buffer.len());
        if let (Some(destination), Some(source)) = (buffer.get_mut(..count), data.get(..count)) {
            destination.copy_from_slice(source);
        }
        Ok(count)
    }

    async fn control_out(
        &mut self,
        request: ControlRequest,
        data: &[u8],
        timeout: Duration,
    ) -> Result<(), TransportError> {
        check_control_length(data.len())?;
        match self.route_of(&request, false)? {
            Route::Interface => match &self.interface {
                Some(interface) => interface
                    .control_out(request_out(request, data), timeout)
                    .wait()
                    .map_err(transfer_error),
                None => Err(needs_interface()),
            },
            Route::Device => device_out(&self.device, request_out(request, data), timeout)
                .map_err(transfer_error),
            Route::Descriptor | Route::ClaimInterface | Route::NeedsInterface => {
                Err(needs_interface())
            }
        }
    }

    async fn select_interface(
        &mut self,
        interface: u8,
        alternate: u8,
    ) -> Result<(), TransportError> {
        // Release the interface that was claimed before: a device claims one interface at a time.
        self.interface = None;
        let claimed = self
            .device
            .claim_interface(interface)
            .wait()
            .map_err(|error| error_of(&format!("cannot claim interface {interface}"), &error))?;
        if needs_set_interface(alternate, claimed.descriptors().count()) {
            claimed.set_alt_setting(alternate).wait().map_err(|error| {
                alternate_error(
                    &format!(
                        "cannot select alternate setting {alternate} of interface {interface}"
                    ),
                    &error,
                    STALL_CODE,
                )
            })?;
        }
        self.interface = Some(claimed);
        Ok(())
    }

    async fn reset(&mut self) -> Result<(), TransportError> {
        self.interface = None;
        self.device
            .reset()
            .wait()
            .map_err(|error| reset_error(error.kind(), cfg!(windows), &error.to_string()))
    }

    async fn bulk_out(
        &mut self,
        endpoint: u8,
        data: &[u8],
        timeout: Duration,
    ) -> Result<(), TransportError> {
        check_bulk_length(data.len())?;
        let mut opened = self.endpoint::<Out>(endpoint)?;
        let completion = transfer(&mut opened, Buffer::from(data.to_vec()), timeout)?;
        completion.status.map_err(transfer_error)?;
        check_sent(completion.actual_len, data.len())
    }

    async fn bulk_in(
        &mut self,
        endpoint: u8,
        buffer: &mut [u8],
        timeout: Duration,
    ) -> Result<usize, TransportError> {
        check_bulk_length(buffer.len())?;
        let mut opened = self.endpoint::<In>(endpoint)?;
        let length = in_length(buffer.len(), opened.max_packet_size()).ok_or_else(|| {
            TransportError::Io {
                message: "the bulk transfer is too long".to_string(),
            }
        })?;
        let completion = transfer(&mut opened, Buffer::new(length), timeout)?;
        completion.status.map_err(transfer_error)?;
        let received: &[u8] = &completion.buffer;
        check_received(received.len(), buffer.len())?;
        if let Some(destination) = buffer.get_mut(..received.len()) {
            destination.copy_from_slice(received);
        }
        Ok(received.len())
    }

    async fn clear_halt(&mut self, endpoint: u8) -> Result<(), TransportError> {
        let context = format!("cannot clear the halt of the endpoint 0x{endpoint:02x}");
        let result = if endpoint & 0x80 != 0 {
            self.endpoint::<In>(endpoint)?.clear_halt().wait()
        } else {
            self.endpoint::<Out>(endpoint)?.clear_halt().wait()
        };
        result.map_err(|error| error_of(&context, &error))
    }

    async fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }

    fn identity(&self) -> UsbIdentity {
        self.identity.clone()
    }
}

/// The USB devices of the host.
pub fn list_devices() -> Result<Vec<UsbDeviceInformation>, TransportError> {
    let devices = nusb::list_devices()
        .wait()
        .map_err(|error| error_of("cannot list the USB devices", &error))?;
    Ok(devices
        .map(|device| UsbDeviceInformation {
            identity: identity_of(&device),
            product: device.product_string().map(str::to_string),
            bus: device.bus_id().to_string(),
            address: device.device_address(),
        })
        .collect())
}

/// Remembers `error` in `failure`, unless it only says that the device is not there (yet) or
/// left: the next try may find it, and the user needs the error that does not go away.
fn keep(failure: &mut Option<TransportError>, error: TransportError) {
    if !matches!(
        error,
        TransportError::NotFound { .. } | TransportError::Disconnected
    ) {
        *failure = Some(error);
    }
}

/// The class, the subclass and the protocol of each interface of the active configuration of a
/// device, as `nusb` gives them: the current alternate setting on Linux, the first on Windows.
fn interfaces_of(information: &nusb::DeviceInfo) -> Vec<UsbInterface> {
    information
        .interfaces()
        .map(|interface| {
            UsbInterface::new(
                interface.class(),
                interface.subclass(),
                interface.protocol(),
            )
        })
        .collect()
}

/// Opens the first device that `filter` selects and that `open` accepts, trying again every
/// `POLL_INTERVAL` until `timeout` has passed. `clock` gives the time since the start and
/// `pause` waits. The wait stops at once when a device opens. Else it lasts the whole `timeout`:
/// one attempt, then one more after each pause, and the last attempt gives the error.
///
/// The error of a device that is selected and does not open (no permission, for example) is
/// kept, and the wait ends with it if the device stays. When no device is selected, the device is
/// gone: the wait then ends with `NotFound`, not with the error of a device that is no longer
/// there. When a device of the vendor and the product is there but its interfaces do not match
/// the filter, or the system gave none, the `NotFound` error says so.
fn open_within<H, T>(
    filter: &UsbFilter,
    timeout: Duration,
    mut clock: impl FnMut() -> Duration,
    mut pause: impl FnMut(Duration),
    mut list: impl FnMut() -> Result<Vec<(UsbIdentity, Vec<UsbInterface>, H)>, TransportError>,
    mut open: impl FnMut(H) -> Result<T, TransportError>,
) -> Result<T, TransportError> {
    let mut failure = None;
    let mut near_miss = false;
    loop {
        // Listing and opening errors are retried: the device may still be appearing.
        match list() {
            Ok(devices) => {
                let mut selected = false;
                near_miss = false;
                for (identity, interfaces, handle) in devices {
                    if !filter.matches(&identity, &interfaces) {
                        near_miss |= filter.device.matches(&identity);
                        continue;
                    }
                    selected = true;
                    match open(handle) {
                        Ok(opened) => return Ok(opened),
                        Err(error) => keep(&mut failure, error),
                    }
                }
                if !selected {
                    failure = None;
                }
            }
            Err(error) => keep(&mut failure, error),
        }
        let elapsed = clock();
        if elapsed >= timeout {
            return Err(failure.unwrap_or_else(|| TransportError::NotFound {
                filter: if near_miss {
                    format!(
                        "{filter} (a device {} is present, but its interfaces do not match or \
                         cannot be read)",
                        filter.device
                    )
                } else {
                    filter.to_string()
                },
            }));
        }
        pause(POLL_INTERVAL.min(timeout - elapsed));
    }
}

impl UsbProvider for NativeUsbProvider {
    type Device = NativeUsbDevice;

    async fn open(
        &mut self,
        filter: &UsbFilter,
        timeout: Duration,
    ) -> Result<NativeUsbDevice, TransportError> {
        let start = Instant::now();
        open_within(
            filter,
            timeout,
            || start.elapsed(),
            std::thread::sleep,
            || {
                let devices = nusb::list_devices()
                    .wait()
                    .map_err(|error| error_of("cannot list the USB devices", &error))?;
                Ok(devices
                    .map(|device| (identity_of(&device), interfaces_of(&device), device))
                    .collect())
            },
            |information| {
                let identity = identity_of(&information);
                let name = format!("{:04x}:{:04x}", identity.vendor, identity.product);
                let device = information
                    .open()
                    .wait()
                    .map_err(|error| error_of(&format!("cannot open the device {name}"), &error))?;
                Ok(NativeUsbDevice {
                    device,
                    interface: None,
                    identity,
                })
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanoflash_layout::transport::{DeviceFilter, InterfaceFilter};
    use std::cell::{Cell, RefCell};

    fn request(kind: RequestKind, recipient: Recipient, request: u8) -> ControlRequest {
        ControlRequest {
            kind,
            recipient,
            request,
            value: 0x0200,
            index: 0x0102,
        }
    }

    #[test]
    fn a_request_keeps_every_field_for_nusb() {
        let setup = request(RequestKind::Vendor, Recipient::Endpoint, 0x30);
        let incoming = request_in(setup, 64);
        assert_eq!(incoming.control_type, ControlType::Vendor);
        assert_eq!(incoming.recipient, NusbRecipient::Endpoint);
        assert_eq!(
            (
                incoming.request,
                incoming.value,
                incoming.index,
                incoming.length
            ),
            (0x30, 0x0200, 0x0102, 64)
        );
        let outgoing = request_out(
            request(RequestKind::Class, Recipient::Interface, 1),
            &[1, 2, 3],
        );
        assert_eq!(outgoing.control_type, ControlType::Class);
        assert_eq!(outgoing.recipient, NusbRecipient::Interface);
        assert_eq!(outgoing.data, [1, 2, 3]);
        let standard = request_in(request(RequestKind::Standard, Recipient::Other, 6), 0);
        assert_eq!(standard.control_type, ControlType::Standard);
        assert_eq!(standard.recipient, NusbRecipient::Other);
        let device = request_in(request(RequestKind::Standard, Recipient::Device, 6), 0);
        assert_eq!(device.recipient, NusbRecipient::Device);
    }

    #[test]
    fn an_in_transfer_asks_for_whole_packets() {
        assert_eq!(in_length(0, 64), Some(64));
        assert_eq!(in_length(1, 64), Some(64));
        assert_eq!(in_length(64, 64), Some(64));
        assert_eq!(in_length(65, 64), Some(128));
        assert_eq!(in_length(4096, 512), Some(4096));
        // A descriptor that gives no packet size does not divide by zero.
        assert_eq!(in_length(3, 0), Some(3));
        assert_eq!(in_length(usize::MAX, 64), None);
    }

    #[test]
    fn a_bulk_transfer_checks_its_length() {
        assert_eq!(check_received(64, 64), Ok(()));
        assert_eq!(check_received(0, 64), Ok(()));
        match check_received(65, 64) {
            Err(TransportError::Io { message }) => assert!(message.contains("65 bytes")),
            other => panic!("{other:?}"),
        }
        assert_eq!(check_sent(32, 32), Ok(()));
        match check_sent(16, 32) {
            Err(TransportError::Io { message }) => {
                assert_eq!(
                    message,
                    "the device took 16 of the 32 bytes of the transfer"
                );
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            needs_claimed_interface(),
            TransportError::Io { .. }
        ));
    }

    #[test]
    fn descriptor_requests_name_a_type_and_an_index() {
        assert_eq!(descriptor_parts(0x0200), (2, 0));
        assert_eq!(descriptor_parts(0x0301), (3, 1));
        assert_eq!(descriptor_parts(0xffff), (0xff, 0xff));
    }

    #[test]
    fn the_route_follows_the_platform() {
        let descriptor = request(RequestKind::Standard, Recipient::Device, GET_DESCRIPTOR);
        let dfu = request(RequestKind::Class, Recipient::Interface, 3);
        // Linux and macOS: the interface when there is one, else the device.
        assert_eq!(route(&descriptor, true, false, false), Route::Device);
        assert_eq!(route(&dfu, true, false, false), Route::Device);
        assert_eq!(route(&dfu, true, true, false), Route::Interface);
        assert_eq!(route(&descriptor, true, true, false), Route::Interface);
        // Windows: descriptors through the device, the rest through a claimed interface.
        assert_eq!(route(&descriptor, true, false, true), Route::Descriptor);
        assert_eq!(route(&descriptor, true, true, true), Route::Descriptor);
        // A request to an interface claims it when none is claimed, also `DFU_DETACH` before
        // `select_interface`.
        assert_eq!(route(&dfu, true, false, true), Route::ClaimInterface);
        assert_eq!(route(&dfu, false, false, true), Route::ClaimInterface);
        assert_eq!(route(&dfu, true, true, true), Route::Interface);
        // Only a read of a descriptor is a descriptor request.
        assert_eq!(
            route(&descriptor, false, false, true),
            Route::NeedsInterface
        );
        let other = request(RequestKind::Standard, Recipient::Device, 0x09);
        assert_eq!(route(&other, true, false, true), Route::NeedsInterface);
        let class = request(RequestKind::Class, Recipient::Device, GET_DESCRIPTOR);
        assert_eq!(route(&class, true, false, true), Route::NeedsInterface);
        let endpoint = request(RequestKind::Standard, Recipient::Endpoint, 0x01);
        assert_eq!(route(&endpoint, false, false, true), Route::NeedsInterface);
        // The other platforms never claim for a request.
        assert_eq!(route(&dfu, false, false, false), Route::Device);
    }

    #[test]
    fn a_request_to_an_interface_names_it_by_the_low_byte_of_the_index() {
        assert_eq!(interface_number(0x0000), 0);
        assert_eq!(interface_number(0x0002), 2);
        assert_eq!(interface_number(0x0102), 2);
        assert_eq!(interface_number(0xffff), 0xff);
    }

    #[test]
    fn a_failed_claim_for_a_request_is_not_an_io_error() {
        // A missing driver, a permission or a program that holds the interface: none of them
        // is a request that the device dropped.
        for kind in [
            ErrorKind::Unsupported,
            ErrorKind::PermissionDenied,
            ErrorKind::Busy,
            ErrorKind::Other,
        ] {
            assert!(matches!(
                claim_error(kind, "cannot claim interface 2", "raw text"),
                TransportError::Unsupported { message }
                    if message.starts_with("cannot claim interface 2: ")
            ));
        }
        assert_eq!(
            claim_error(ErrorKind::Disconnected, "x", "gone"),
            TransportError::Disconnected
        );
    }

    #[test]
    fn a_request_that_names_no_interface_is_not_an_io_error() {
        // The engine takes `Io` for a `DFU_DETACH` that the device dropped.
        assert!(matches!(
            needs_interface(),
            TransportError::Unsupported { .. }
        ));
    }

    #[test]
    fn transfer_errors_keep_the_stall_and_the_disconnection() {
        assert_eq!(transfer_error(TransferError::Stall), TransportError::Stall);
        assert_eq!(
            transfer_error(TransferError::Disconnected),
            TransportError::Disconnected
        );
        for error in [
            TransferError::Cancelled,
            TransferError::Fault,
            TransferError::InvalidArgument,
            TransferError::Unknown(5),
        ] {
            assert!(matches!(transfer_error(error), TransportError::Io { .. }));
        }
        match transfer_error(TransferError::Cancelled) {
            TransportError::Io { message } => assert!(message.contains("timed out"), "{message}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_code_of_the_platform_tells_a_stall() {
        assert!(is_stall(Some(32), 32));
        assert!(!is_stall(Some(5), 32));
        assert!(!is_stall(None, 32));
        // The codes of nusb for a stalled pipe: EPIPE, IOReturn and ERROR_GEN_FAILURE.
        #[cfg(target_os = "linux")]
        assert_eq!(STALL_CODE, 32);
        #[cfg(target_os = "macos")]
        assert_eq!(STALL_CODE, 0xe000_404f);
        #[cfg(windows)]
        assert_eq!(STALL_CODE, 31);
    }

    #[test]
    fn a_reset_that_the_platform_refuses_says_why() {
        let message = |kind, windows| match reset_error(kind, windows, "raw text") {
            TransportError::Io { message } => message,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            message(ErrorKind::Unsupported, true),
            "cannot reset the device: a bus reset is not possible on Windows"
        );
        assert!(!message(ErrorKind::Unsupported, true).contains("WinUSB"));
        assert!(message(ErrorKind::Unsupported, false).contains("platform or the driver"));
        // The other kinds keep their hints.
        assert!(message(ErrorKind::PermissionDenied, false).contains("udev"));
        assert_eq!(
            reset_error(ErrorKind::Disconnected, true, ""),
            TransportError::Disconnected
        );
    }

    #[test]
    fn errors_of_the_host_get_a_hint() {
        assert_eq!(
            classify(ErrorKind::Disconnected, "x", "gone"),
            TransportError::Disconnected
        );
        let message = |kind| match classify(kind, "cannot open", "raw text") {
            TransportError::Io { message } => message,
            other => panic!("{other:?}"),
        };
        assert!(message(ErrorKind::PermissionDenied).contains("udev"));
        assert!(message(ErrorKind::Unsupported).contains("WinUSB"));
        assert!(message(ErrorKind::Busy).starts_with("cannot open: "));
        assert_eq!(message(ErrorKind::Other), "cannot open: raw text");
    }

    fn filter(vendor: u16, product: Option<u16>) -> UsbFilter {
        UsbFilter::from(DeviceFilter {
            vendor,
            product,
            serial_number: None,
        })
    }

    fn identity(vendor: u16, product: u16) -> UsbIdentity {
        UsbIdentity {
            vendor,
            product,
            serial_number: None,
        }
    }

    /// The count of attempts and the time that the waits took, on a clock that only the waits move.
    struct Run {
        attempts: Cell<u32>,
        now: Cell<Duration>,
        pauses: RefCell<Vec<Duration>>,
    }

    impl Run {
        fn new() -> Run {
            Run {
                attempts: Cell::new(0),
                now: Cell::new(Duration::ZERO),
                pauses: RefCell::new(Vec::new()),
            }
        }

        fn open(
            &self,
            filter: &UsbFilter,
            timeout: Duration,
            mut list: impl FnMut(
                u32,
            )
                -> Result<Vec<(UsbIdentity, Vec<UsbInterface>, u32)>, TransportError>,
            open: impl FnMut(u32) -> Result<u32, TransportError>,
        ) -> Result<u32, TransportError> {
            open_within(
                filter,
                timeout,
                || self.now.get(),
                |duration| {
                    self.now.set(self.now.get() + duration);
                    self.pauses.borrow_mut().push(duration);
                },
                || {
                    self.attempts.set(self.attempts.get() + 1);
                    list(self.attempts.get())
                },
                open,
            )
        }
    }

    #[test]
    fn a_device_that_never_comes_ends_the_wait_with_not_found() {
        let run = Run::new();
        let result = run.open(
            &filter(0x0483, Some(0xdf11)),
            Duration::from_millis(350),
            |_| Ok(vec![(identity(0x1209, 1), vec![], 7)]),
            |_| panic!("no device is selected"),
        );
        assert_eq!(
            result,
            Err(TransportError::NotFound {
                filter: "0483:df11".to_string()
            })
        );
        // Attempts at 0, 100, 200, 300 and 350 ms.
        assert_eq!(run.attempts.get(), 5);
        assert_eq!(run.now.get(), Duration::from_millis(350));
        assert_eq!(run.pauses.borrow().last(), Some(&Duration::from_millis(50)));
    }

    #[test]
    fn a_zero_timeout_makes_one_attempt() {
        let run = Run::new();
        let result = run.open(&filter(1, None), Duration::ZERO, |_| Ok(Vec::new()), Ok);
        assert!(matches!(result, Err(TransportError::NotFound { .. })));
        assert_eq!((run.attempts.get(), run.pauses.borrow().len()), (1, 0));
    }

    #[test]
    fn a_device_that_appears_is_opened_and_the_wait_stops() {
        let run = Run::new();
        let result = run.open(
            &filter(0x0483, None),
            // The longest timeout: the wait ends when the device comes, not on the clock.
            Duration::MAX,
            |attempt| {
                Ok(if attempt < 3 {
                    Vec::new()
                } else {
                    vec![
                        (identity(0x1209, 1), vec![], 1),
                        (identity(0x0483, 0xdf11), vec![], 2),
                    ]
                })
            },
            Ok,
        );
        assert_eq!(result, Ok(2));
        assert_eq!(run.attempts.get(), 3);
        assert_eq!(run.pauses.borrow().len(), 2);
    }

    #[test]
    fn the_error_of_a_device_that_stays_ends_the_wait() {
        let run = Run::new();
        let denied = TransportError::Io {
            message: "permission denied".to_string(),
        };
        let result = run.open(
            &filter(0x0483, None),
            Duration::from_millis(200),
            |_| Ok(vec![(identity(0x0483, 0xdf11), vec![], 1)]),
            |_| Err(denied.clone()),
        );
        assert_eq!(result, Err(denied));
        assert_eq!(run.attempts.get(), 3);
    }

    #[test]
    fn the_error_of_a_device_that_left_is_forgotten() {
        let run = Run::new();
        let result = run.open(
            &filter(0x0483, None),
            Duration::from_millis(200),
            |attempt| {
                Ok(if attempt == 1 {
                    vec![(identity(0x0483, 0xdf11), vec![], 1)]
                } else {
                    Vec::new()
                })
            },
            |_| {
                Err(TransportError::Io {
                    message: "permission denied".to_string(),
                })
            },
        );
        assert!(matches!(result, Err(TransportError::NotFound { .. })));
        // A device that left while it opened is not an error to report either.
        let run = Run::new();
        let result = run.open(
            &filter(0x0483, None),
            Duration::from_millis(100),
            |_| Ok(vec![(identity(0x0483, 0xdf11), vec![], 1)]),
            |_| Err(TransportError::Disconnected),
        );
        assert!(matches!(result, Err(TransportError::NotFound { .. })));
    }

    #[test]
    fn a_listing_error_is_retried_and_reported_at_the_end() {
        let run = Run::new();
        let result = run.open(
            &filter(1, None),
            Duration::from_millis(100),
            |attempt| {
                if attempt == 1 {
                    Err(TransportError::Io {
                        message: "cannot list".to_string(),
                    })
                } else {
                    Ok(Vec::new())
                }
            },
            Ok,
        );
        assert!(matches!(result, Err(TransportError::NotFound { .. })));
        let run = Run::new();
        let result = run.open(
            &filter(1, None),
            Duration::from_millis(100),
            |_| {
                Err(TransportError::Io {
                    message: "cannot list".to_string(),
                })
            },
            Ok,
        );
        assert_eq!(
            result,
            Err(TransportError::Io {
                message: "cannot list".to_string()
            })
        );
    }

    #[test]
    fn a_device_without_the_interface_is_skipped_for_the_next_one() {
        // The ST-Link comes first and has the vendor of the DFU device, but no DFU interface.
        let interface = |class, subclass| UsbInterface::new(class, subclass, 0);
        let devices = || {
            Ok(vec![
                (identity(0x0483, 0x374b), vec![interface(0x08, 0x06)], 1),
                (identity(0x0483, 0xdf11), vec![interface(0xfe, 0x01)], 2),
            ])
        };
        let dfu =
            filter(0x0483, None).with_interface(InterfaceFilter::new(0xfe).with_subclass(0x01));
        let run = Run::new();
        let tried = RefCell::new(Vec::new());
        let result = run.open(
            &dfu,
            Duration::from_millis(100),
            |_| devices(),
            |handle| {
                tried.borrow_mut().push(handle);
                Ok(handle)
            },
        );
        assert_eq!(result, Ok(2));
        assert_eq!(*tried.borrow(), [2]);
        // Without the interface in the filter, the first device of the vendor opens.
        let run = Run::new();
        let result = run.open(
            &filter(0x0483, None),
            Duration::from_millis(100),
            |_| devices(),
            Ok,
        );
        assert_eq!(result, Ok(1));
        // When no device has the interface, the wait ends with NotFound. It names the interface
        // and says that a device of the vendor is there.
        let run = Run::new();
        let result = run.open(
            &dfu,
            Duration::from_millis(100),
            |_| {
                Ok(vec![(
                    identity(0x0483, 0x374b),
                    vec![interface(0x08, 0x06)],
                    1,
                )])
            },
            |_| panic!("no device has the interface"),
        );
        match result {
            Err(TransportError::NotFound { filter }) => {
                assert_eq!(
                    filter,
                    "0483:* with an interface of class 0xfe and subclass 0x01 (a device \
                     0483:* is present, but its interfaces do not match or cannot be read)"
                );
            }
            other => panic!("{other:?}"),
        }
        // A device of another vendor is not a near miss, and a device without interfaces is.
        for (devices, near) in [
            (
                vec![(identity(0x1209, 1), vec![interface(0x08, 0x06)], 1)],
                false,
            ),
            (vec![(identity(0x0483, 1), vec![], 1)], true),
            (vec![], false),
        ] {
            let run = Run::new();
            let result = run.open(
                &dfu,
                Duration::from_millis(100),
                |_| Ok(devices.clone()),
                |_| panic!("no device has the interface"),
            );
            match result {
                Err(TransportError::NotFound { filter }) => {
                    assert_eq!(filter.contains("is present"), near, "{filter}");
                }
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn the_protocol_tells_the_runtime_interface_from_the_dfu_mode() {
        // After a detach, the device can stay listed with its runtime interface for a while.
        let run = Run::new();
        let dfu_mode = filter(0x0483, Some(0xdf11)).with_interface(
            InterfaceFilter::new(0xfe)
                .with_subclass(0x01)
                .with_protocol(0x02),
        );
        let attempts = Cell::new(0);
        let tried = RefCell::new(Vec::new());
        let result = run.open(
            &dfu_mode,
            Duration::from_millis(1000),
            |_| {
                attempts.set(attempts.get() + 1);
                let protocol = if attempts.get() < 3 { 1 } else { 2 };
                Ok(vec![(
                    identity(0x0483, 0xdf11),
                    vec![UsbInterface::new(0xfe, 0x01, protocol)],
                    7,
                )])
            },
            |handle| {
                tried.borrow_mut().push(attempts.get());
                Ok(handle)
            },
        );
        // The first two attempts see the runtime interface and skip it. The third sees the DFU
        // mode and opens.
        assert_eq!(result, Ok(7));
        assert_eq!(*tried.borrow(), [3]);
    }

    #[test]
    fn the_first_device_that_opens_wins() {
        let run = Run::new();
        let tried = RefCell::new(Vec::new());
        let result = run.open(
            &filter(0x0483, None),
            Duration::from_millis(100),
            |_| {
                Ok(vec![
                    (identity(0x0483, 1), vec![], 10),
                    (identity(0x0483, 2), vec![], 20),
                    (identity(0x0483, 3), vec![], 30),
                ])
            },
            |handle| {
                tried.borrow_mut().push(handle);
                if handle == 10 {
                    Err(TransportError::Io {
                        message: "busy".to_string(),
                    })
                } else {
                    Ok(handle)
                }
            },
        );
        assert_eq!(result, Ok(20));
        assert_eq!(*tried.borrow(), [10, 20]);
    }

    #[test]
    fn listing_the_devices_does_not_fail_without_a_bus() {
        // The sandbox of a build may have no USB bus. The call must still end with a list or an
        // error and never panic.
        match list_devices() {
            Ok(devices) => assert!(devices.len() < 1_000_000),
            Err(TransportError::Io { .. }) => {}
            Err(other) => panic!("{other:?}"),
        }
    }

    #[test]
    fn opening_a_device_that_is_not_there_gives_not_found_after_the_timeout() {
        let mut provider = NativeUsbProvider;
        let start = Instant::now();
        let result = pollster::block_on(
            provider.open(&filter(0xffff, Some(0xffff)), Duration::from_millis(250)),
        );
        assert!(matches!(
            result.err(),
            Some(TransportError::NotFound { .. } | TransportError::Io { .. })
        ));
        assert!(start.elapsed() >= Duration::from_millis(250));
        assert!(start.elapsed() < Duration::from_secs(10));
    }
}
