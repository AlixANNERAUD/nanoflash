//! The USB transport of the browser, over WebUSB (Chromium-based browsers).
//!
//! A [`WebUsbDevice`] wraps a `USBDevice` the page obtained from `navigator.usb`; a
//! [`WebUsbProvider`] finds a device that came back as a new `USBDevice` among the devices the
//! page was granted. Both stay `no_std`: time is measured by `setTimeout`, not by a clock.
//!
//! The device carries control transfers and bulk transfers, as the [`UsbDevice`] trait does. A
//! browser gives a page a device only after the user chose it in a chooser that a click opens
//! (`navigator.usb.requestDevice`): the page does that before it calls into this crate.
//!
//! WebUSB has no timeout on a transfer and no way to cancel one. A transfer that does not end
//! within its timeout is an error, and the transfer stays pending in the browser. A control or
//! bulk OUT transfer that ends after its timeout still reaches the device, and later transfers wait
//! behind it on the same endpoint. A bulk IN transfer that stays pending takes the next data of its
//! endpoint. An engine stops at the first timeout of a bulk transfer:
//! [`UsbDevice::has_pending_transfer`] tells it.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod bindings;

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use js_sys::{Array, ArrayBuffer, Object, Promise, Reflect, Uint8Array};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use nanoflash_layout::transport::{
    ControlRequest, Duration, Recipient, RequestKind, TransportError, UsbDevice, UsbFilter,
    UsbIdentity, UsbInterface, UsbProvider, check_bulk_length, check_control_length,
    needs_set_interface,
};

/// How long opening, closing, claiming, selecting or listing may take.
const DEVICE_TIMEOUT: Duration = Duration::from_secs(3);

/// How long a reset of the bus may take.
const RESET_TIMEOUT: Duration = Duration::from_secs(5);

/// How often the provider looks for a device that has not appeared yet.
const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// An object with the given properties.
fn object(properties: &[(&str, JsValue)]) -> Object {
    let object = Object::new();
    for (name, value) in properties {
        // Setting a property of a fresh plain object cannot fail.
        let _ = Reflect::set(&object, &JsValue::from_str(name), value);
    }
    object
}

/// A property of `value`, `undefined` when it has none or is not an object.
fn property(value: &JsValue, name: &str) -> JsValue {
    if !value.is_object() {
        return JsValue::UNDEFINED;
    }
    Reflect::get(value, &JsValue::from_str(name)).unwrap_or(JsValue::UNDEFINED)
}

/// The items of `value` when it is an array, none otherwise.
fn items(value: &JsValue) -> Vec<JsValue> {
    // `Array.from` throws for `undefined` and `null`.
    if value.is_object() {
        Array::from(value).iter().collect()
    } else {
        Vec::new()
    }
}

/// The `name` of a JavaScript error, such as `NotFoundError`.
fn error_name(error: &JsValue) -> Option<String> {
    property(error, "name").as_string()
}

/// What a JavaScript error says: its `message`, else its string form.
fn describe(error: &JsValue) -> String {
    if let Some(message) = property(error, "message").as_string() {
        return message;
    }
    if let Some(text) = error.as_string() {
        return text;
    }
    bindings::string(error).unwrap_or_else(|_| "an unknown error".to_string())
}

/// The transport error for a rejection of WebUSB: a device that left (`NotFoundError`) is
/// `Disconnected`.
fn transport_error(error: &JsValue) -> TransportError {
    match error_name(error).as_deref() {
        Some("NotFoundError") => TransportError::Disconnected,
        _ => TransportError::Io {
            message: describe(error),
        },
    }
}

/// The milliseconds of `duration`, at most `i32::MAX` (24 days) as `setTimeout` takes.
fn milliseconds(duration: Duration) -> i32 {
    i32::try_from(duration.as_millis()).unwrap_or(i32::MAX)
}

/// Waits up to `limit` for `promise`: its value, `None` when the limit passed first, or what it
/// rejected with.
async fn bounded(promise: &Promise, limit: Duration) -> Result<Option<JsValue>, JsValue> {
    // The timer resolves to an object nothing else can give.
    let expired: JsValue = Object::new().into();
    let mut id = JsValue::UNDEFINED;
    let timer = Promise::new(&mut |resolve, _reject| {
        id = bindings::set_timeout_with(&resolve, milliseconds(limit), &expired);
    });
    let outcome = JsFuture::from(Promise::race(&Array::of2(promise, &timer))).await;
    if matches!(&outcome, Ok(value) if Object::is(value, &expired)) {
        return Ok(None);
    }
    bindings::clear_timeout(&id);
    outcome.map(Some)
}

/// Waits up to `limit` for the promise a call of WebUSB returned, `None` when the limit passed
/// first; what it threw or rejected with is a transport error.
async fn settled(
    promise: Result<Promise, JsValue>,
    limit: Duration,
) -> Result<Option<JsValue>, TransportError> {
    let promise = promise.map_err(|error| transport_error(&error))?;
    bounded(&promise, limit)
        .await
        .map_err(|error| transport_error(&error))
}

/// The error of `what` when it takes longer than `limit`.
fn expired(what: &str, limit: Duration) -> TransportError {
    TransportError::Io {
        message: alloc::format!("{what} did not finish within {} ms", limit.as_millis()),
    }
}

/// [`settled`], where the limit passing first is an error too, naming `what` was done.
async fn wait(
    promise: Result<Promise, JsValue>,
    limit: Duration,
    what: &str,
) -> Result<JsValue, TransportError> {
    settled(promise, limit)
        .await?
        .ok_or_else(|| expired(what, limit))
}

/// Waits for `duration`.
async fn sleep(duration: Duration) {
    let promise = Promise::new(&mut |resolve, _reject| {
        bindings::set_timeout(&resolve, milliseconds(duration));
    });
    // The promise only resolves.
    let _ = JsFuture::from(promise).await;
}

/// A whole number of at most 16 bits, such as a USB identifier.
fn identifier(value: &JsValue) -> Option<u16> {
    let number = value.as_f64()?;
    if !(0.0..=f64::from(u16::MAX)).contains(&number) {
        return None;
    }
    // In range, so the conversion only drops a fraction, which makes the identifier invalid.
    let identifier = number as u16;
    (f64::from(identifier) == number).then_some(identifier)
}

/// A whole number of at most 32 bits, such as the offset or the length of a view of a buffer.
fn whole(value: f64) -> Option<u32> {
    if !(0.0..=f64::from(u32::MAX)).contains(&value) {
        return None;
    }
    // In range, so the conversion only drops a fraction, which makes the number invalid.
    let whole = value as u32;
    (f64::from(whole) == value).then_some(whole)
}

/// A whole number of at most 8 bits, such as an interface class.
fn byte(value: &JsValue) -> Option<u8> {
    identifier(value).and_then(|number| u8::try_from(number).ok())
}

/// The setup stage of a control transfer, as WebUSB takes it.
fn setup(request: &ControlRequest) -> Object {
    let kind = match request.kind {
        RequestKind::Standard => "standard",
        RequestKind::Class => "class",
        RequestKind::Vendor => "vendor",
    };
    let recipient = match request.recipient {
        Recipient::Device => "device",
        Recipient::Interface => "interface",
        Recipient::Endpoint => "endpoint",
        Recipient::Other => "other",
    };
    object(&[
        ("requestType", JsValue::from_str(kind)),
        ("recipient", JsValue::from_str(recipient)),
        ("request", JsValue::from(request.request)),
        ("value", JsValue::from(request.value)),
        ("index", JsValue::from(request.index)),
    ])
}

/// The vendor, the product and the serial number of `device`, when it has both identifiers.
fn identity_of(device: &bindings::Device) -> Option<UsbIdentity> {
    Some(UsbIdentity {
        vendor: identifier(&device.vendor_id())?,
        product: identifier(&device.product_id())?,
        serial_number: device.serial_number().as_string(),
    })
}

/// The interfaces of `device`: those of its selected configuration, else of its first one, each
/// with its first alternate setting, as the trait [`UsbProvider`] says. Reading them needs no
/// open device.
fn interfaces_of(device: &bindings::Device) -> Vec<UsbInterface> {
    let mut configuration = device.configuration();
    if !configuration.is_object() {
        configuration = items(&device.configurations())
            .into_iter()
            .next()
            .unwrap_or(JsValue::UNDEFINED);
    }
    items(&property(&configuration, "interfaces"))
        .iter()
        .filter_map(|interface| {
            let alternates = items(&property(interface, "alternates"));
            let first = alternates.first()?;
            Some(UsbInterface::new(
                byte(&property(first, "interfaceClass"))?,
                byte(&property(first, "interfaceSubclass"))?,
                byte(&property(first, "interfaceProtocol"))?,
            ))
        })
        .collect()
}

/// The interface `number` of the selected configuration of `device`, a `USBInterface`.
fn interface_of(device: &bindings::Device, number: u8) -> Option<JsValue> {
    items(&property(&device.configuration(), "interfaces"))
        .into_iter()
        .find(|interface| {
            identifier(&property(interface, "interfaceNumber")) == Some(u16::from(number))
        })
}

/// Whether the page claimed the interface `number` of `device`.
fn is_claimed(device: &bindings::Device, number: u8) -> bool {
    interface_of(device, number)
        .is_some_and(|interface| property(&interface, "claimed").as_bool() == Some(true))
}

/// How many alternate settings the interface `number` of `device` has, 0 when it is not there.
fn setting_count(device: &bindings::Device, number: u8) -> usize {
    interface_of(device, number).map_or(0, |interface| {
        items(&property(&interface, "alternates")).len()
    })
}

/// The `bConfigurationValue` of the first configuration of `device`, 1 when it lists none.
fn first_configuration(device: &bindings::Device) -> u8 {
    items(&device.configurations())
        .first()
        .and_then(|configuration| byte(&property(configuration, "configurationValue")))
        .unwrap_or(1)
}

/// Closes `device`, a `USBDevice` of WebUSB, waiting at most a few seconds. It releases the
/// interfaces that the page claimed.
pub async fn close_device(device: &JsValue) -> Result<(), TransportError> {
    let device: &bindings::Device = device.unchecked_ref();
    wait(device.close(), DEVICE_TIMEOUT, "closing the device")
        .await
        .map(drop)
}

/// A WebUSB device, open, with a configuration selected.
pub struct WebUsbDevice {
    device: bindings::Device,
    identity: UsbIdentity,
    /// Whether a bulk transfer passed its timeout: the browser still has it.
    pending: bool,
}

impl WebUsbDevice {
    /// Opens `device`, a `USBDevice` of WebUSB, and selects its first configuration when none is
    /// selected. The device needs the permission of the user: the page gets it from
    /// `navigator.usb.requestDevice`, in the handler of a click.
    pub async fn open(device: JsValue) -> Result<WebUsbDevice, TransportError> {
        // A getter of `null` or of a value that is not an object would throw.
        if !device.is_object() {
            return Err(TransportError::Io {
                message: "the device is not a USBDevice".to_string(),
            });
        }
        let device: bindings::Device = device.unchecked_into();
        let identity = identity_of(&device).ok_or_else(|| TransportError::Io {
            message: "the device has no USB vendor and product identifier".to_string(),
        })?;
        if device.opened().as_bool() != Some(true) {
            wait(device.open(), DEVICE_TIMEOUT, "opening the device").await?;
        }
        if !device.configuration().is_object() {
            let value = first_configuration(&device);
            if let Err(error) = wait(
                device.select_configuration(value),
                DEVICE_TIMEOUT,
                "selecting the configuration",
            )
            .await
            {
                // Leave the device as it was found.
                let _ = close_device(&device).await;
                return Err(error);
            }
        }
        Ok(WebUsbDevice {
            device,
            identity,
            pending: false,
        })
    }

    /// Closes the device.
    pub async fn close(self) -> Result<(), TransportError> {
        close_device(&self.device).await
    }

    /// The `USBDevice` of WebUSB.
    pub fn handle(&self) -> JsValue {
        JsValue::clone(&self.device)
    }

    /// Claims the interface `number` when the page has not claimed it. WebUSB refuses a control
    /// transfer to an interface that is not claimed (`InvalidStateError`), so a request to an
    /// interface claims it first, without selecting an alternate setting.
    async fn claim(&self, number: u8) -> Result<(), TransportError> {
        if is_claimed(&self.device, number) {
            return Ok(());
        }
        wait(
            self.device.claim_interface(number),
            DEVICE_TIMEOUT,
            "claiming the interface",
        )
        .await
        .map(drop)
    }

    /// Waits up to `limit` for a bulk transfer, and remembers one that stays pending.
    async fn bulk(
        &mut self,
        promise: Result<Promise, JsValue>,
        limit: Duration,
    ) -> Result<JsValue, TransportError> {
        let result = settled(promise, limit).await?;
        self.pending |= result.is_none();
        result.ok_or_else(|| expired("the bulk transfer", limit))
    }

    /// Claims the interface that `request` is for, when it is one. The interface number is the
    /// low byte of `index`, as Chromium reads it. A request to an endpoint is left to the
    /// browser.
    async fn claim_for(&self, request: &ControlRequest) -> Result<(), TransportError> {
        if request.recipient != Recipient::Interface {
            return Ok(());
        }
        match u8::try_from(request.index & 0xff) {
            Ok(number) => self.claim(number).await,
            Err(_) => Ok(()),
        }
    }
}

/// What a finished control transfer says: `Ok` when it is `ok`, a stall, or an error.
fn check_status(result: &JsValue) -> Result<(), TransportError> {
    match property(result, "status").as_string().as_deref() {
        Some("ok") => Ok(()),
        Some("stall") => Err(TransportError::Stall),
        Some("babble") => Err(TransportError::Io {
            message: "the device sent more data than the transfer holds".to_string(),
        }),
        Some(other) => Err(TransportError::Io {
            message: alloc::format!("the transfer ended with the status \"{other}\""),
        }),
        None => Err(TransportError::Io {
            message: "the transfer gave no status".to_string(),
        }),
    }
}

impl UsbDevice for WebUsbDevice {
    async fn control_in(
        &mut self,
        request: ControlRequest,
        buffer: &mut [u8],
        timeout: Duration,
    ) -> Result<usize, TransportError> {
        let length = check_control_length(buffer.len())?;
        self.claim_for(&request).await?;
        let result = wait(
            self.device.control_transfer_in(&setup(&request), length),
            timeout,
            "the control transfer",
        )
        .await?;
        check_status(&result)?;
        copy_data(&result, buffer)
    }

    async fn control_out(
        &mut self,
        request: ControlRequest,
        data: &[u8],
        timeout: Duration,
    ) -> Result<(), TransportError> {
        check_control_length(data.len())?;
        self.claim_for(&request).await?;
        let result = wait(
            self.device
                .control_transfer_out(&setup(&request), &chunk_of(data)),
            timeout,
            "the control transfer",
        )
        .await?;
        check_written(&result, data.len())
    }

    async fn bulk_out(
        &mut self,
        endpoint: u8,
        data: &[u8],
        timeout: Duration,
    ) -> Result<(), TransportError> {
        check_bulk_length(data.len())?;
        // WebUSB sends a zero-length packet for an empty buffer, not for `undefined`.
        let chunk: JsValue = Uint8Array::from(data).into();
        let transfer = self.device.transfer_out(endpoint & 0x0f, &chunk);
        let result = self.bulk(transfer, timeout).await?;
        check_written(&result, data.len())
    }

    async fn bulk_in(
        &mut self,
        endpoint: u8,
        buffer: &mut [u8],
        timeout: Duration,
    ) -> Result<usize, TransportError> {
        check_bulk_length(buffer.len())?;
        // At most 65536, so it fits 32 bits.
        let length = u32::try_from(buffer.len()).unwrap_or(u32::MAX);
        let transfer = self.device.transfer_in(endpoint & 0x0f, length);
        let result = self.bulk(transfer, timeout).await?;
        check_status(&result)?;
        copy_data(&result, buffer)
    }

    async fn clear_halt(&mut self, endpoint: u8) -> Result<(), TransportError> {
        let direction = if endpoint & 0x80 != 0 { "in" } else { "out" };
        wait(
            self.device.clear_halt(direction, endpoint & 0x0f),
            DEVICE_TIMEOUT,
            "clearing the halt of the endpoint",
        )
        .await
        .map(drop)
    }

    fn has_pending_transfer(&self) -> bool {
        self.pending
    }

    async fn select_interface(
        &mut self,
        interface: u8,
        alternate: u8,
    ) -> Result<(), TransportError> {
        self.claim(interface).await?;
        if !needs_set_interface(alternate, setting_count(&self.device, interface)) {
            return Ok(());
        }
        wait(
            self.device.select_alternate_interface(interface, alternate),
            DEVICE_TIMEOUT,
            "selecting the alternate setting",
        )
        .await
        .map(drop)
    }

    async fn reset(&mut self) -> Result<(), TransportError> {
        wait(self.device.reset(), RESET_TIMEOUT, "resetting the device")
            .await
            .map(drop)
    }

    async fn sleep(&mut self, duration: Duration) {
        sleep(duration).await;
    }

    fn identity(&self) -> UsbIdentity {
        self.identity.clone()
    }
}

/// The bytes that the host sends, as WebUSB takes them: a copy, because the memory of the module
/// may move while the transfer is pending, and `undefined` for none.
fn chunk_of(data: &[u8]) -> JsValue {
    if data.is_empty() {
        JsValue::UNDEFINED
    } else {
        Uint8Array::from(data).into()
    }
}

/// What a finished transfer that wrote `length` bytes says.
fn check_written(result: &JsValue, length: usize) -> Result<(), TransportError> {
    check_status(result)?;
    match property(result, "bytesWritten").as_f64() {
        Some(written) if written < length as f64 => Err(TransportError::Io {
            message: alloc::format!(
                "the device took {written} of the {length} bytes of the transfer"
            ),
        }),
        _ => Ok(()),
    }
}

/// Copies the `data` of a finished transfer that read into `buffer`, and returns its length.
fn copy_data(result: &JsValue, buffer: &mut [u8]) -> Result<usize, TransportError> {
    let data = property(result, "data");
    if !data.is_object() {
        return Ok(0);
    }
    // A `DataView`, or any view of an `ArrayBuffer`.
    let memory = property(&data, "buffer");
    let not_a_view = || TransportError::Io {
        message: "the device gave data that is not a view of a buffer".to_string(),
    };
    let (Some(offset), Some(count)) = (
        property(&data, "byteOffset").as_f64().and_then(whole),
        property(&data, "byteLength").as_f64().and_then(whole),
    ) else {
        return Err(not_a_view());
    };
    if !memory.is_instance_of::<ArrayBuffer>() {
        return Err(not_a_view());
    }
    // The constructor below throws when the range is not inside the buffer.
    let size = memory.unchecked_ref::<ArrayBuffer>().byte_length();
    if offset.checked_add(count).is_none_or(|end| end > size) {
        return Err(not_a_view());
    }
    let Some(destination) = buffer.get_mut(..count as usize) else {
        return Err(TransportError::Io {
            message: alloc::format!(
                "the device sent {count} bytes, more than the {} that were asked",
                buffer.len()
            ),
        });
    };
    // A buffer that was detached has a size of 0, so an empty view of it needs no copy.
    if count > 0 {
        Uint8Array::new_with_byte_offset_and_length(&memory, offset, count).copy_to(destination);
    }
    Ok(destination.len())
}

/// Opens a device again among the devices the page was granted (`navigator.usb.getDevices()`),
/// and remembers the devices it opened, for the caller to close them.
///
/// A device that comes back after a reset or a detach is a new `USBDevice`: devices granted when
/// the provider was created are tried last, and devices that are open are skipped. A device that
/// shows another vendor or product identifier after the detach (the system bootloader of an STM32
/// is `0483:df11`) is a device the user has not granted: the open fails with `NotGranted`, and
/// the page asks for the device again from a click.
///
/// Chromium keeps the permission of the user only for a device that has a serial number. A device
/// without one loses its permission when it enumerates again, even with the same identity, so
/// the open fails with `NotGranted` after a reset or a detach, and the page asks again from a
/// click.
pub struct WebUsbProvider {
    /// The devices granted when the provider was created.
    known: Vec<JsValue>,
    opened: Vec<JsValue>,
}

impl WebUsbProvider {
    /// A provider that remembers the devices granted now, before the device resets.
    pub async fn new() -> WebUsbProvider {
        let known = match wait(
            bindings::get_devices(),
            DEVICE_TIMEOUT,
            "listing the devices",
        )
        .await
        {
            Ok(devices) => items(&devices),
            Err(_) => Vec::new(),
        };
        WebUsbProvider {
            known,
            opened: Vec::new(),
        }
    }

    /// The `USBDevice` of every device this provider opened.
    pub fn opened(&self) -> Vec<JsValue> {
        self.opened.clone()
    }

    /// Opens the first granted device that `filter` selects, if any. An error is the one of the
    /// last device that matched and did not open.
    async fn open_granted(
        &mut self,
        filter: &UsbFilter,
    ) -> Result<WebUsbDevice, Option<TransportError>> {
        // Listing errors are retried: the device may still be appearing.
        let devices = wait(
            bindings::get_devices(),
            DEVICE_TIMEOUT,
            "listing the devices",
        )
        .await
        .map_err(|_| None)?;
        let (known, fresh): (Vec<JsValue>, Vec<JsValue>) = items(&devices)
            .into_iter()
            .filter(|device| {
                let handle: &bindings::Device = device.unchecked_ref();
                // An open device, such as the one that left, would only refuse to open again.
                handle.opened().as_bool() != Some(true)
                    && identity_of(handle)
                        .is_some_and(|identity| filter.matches(&identity, &interfaces_of(handle)))
            })
            .partition(|device| self.known.iter().any(|known| Object::is(known, device)));
        let mut failure = None;
        // New device objects first, in the order of the list.
        for device in fresh.into_iter().chain(known) {
            match WebUsbDevice::open(device).await {
                Ok(opened) => {
                    self.opened.push(opened.handle());
                    return Ok(opened);
                }
                Err(error) => failure = Some(error),
            }
        }
        Err(failure)
    }
}

impl UsbProvider for WebUsbProvider {
    type Device = WebUsbDevice;

    async fn open(
        &mut self,
        filter: &UsbFilter,
        timeout: Duration,
    ) -> Result<WebUsbDevice, TransportError> {
        let polls = poll_count(timeout);
        let mut poll = 0;
        loop {
            let failure = match self.open_granted(filter).await {
                Ok(device) => return Ok(device),
                Err(failure) => failure,
            };
            if poll >= polls {
                // A device that matched and would not open says why. WebUSB only lists the
                // devices the user granted: a device that came back under another identity needs
                // to be selected once.
                return Err(failure.unwrap_or_else(|| TransportError::NotGranted {
                    filter: filter.to_string(),
                }));
            }
            poll += 1;
            sleep(POLL_INTERVAL).await;
        }
    }
}

/// How many times to look again for a device after the first look, in `timeout`. Counted in
/// polls: the library has no clock.
fn poll_count(timeout: Duration) -> u128 {
    timeout.as_millis() / POLL_INTERVAL.as_millis()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zero_timeout_looks_once_and_a_wait_looks_every_poll_interval() {
        assert_eq!(poll_count(Duration::ZERO), 0);
        assert_eq!(poll_count(Duration::from_millis(249)), 0);
        assert_eq!(poll_count(Duration::from_millis(500)), 2);
        assert_eq!(poll_count(Duration::from_secs(10)), 40);
    }

    #[test]
    fn an_offset_or_a_length_is_a_whole_number_of_at_most_32_bits() {
        assert_eq!(whole(0.0), Some(0));
        assert_eq!(whole(-0.0), Some(0));
        assert_eq!(whole(4_294_967_295.0), Some(u32::MAX));
        assert_eq!(whole(4_294_967_296.0), None);
        assert_eq!(whole(-1.0), None);
        assert_eq!(whole(1.5), None);
        assert_eq!(whole(f64::NAN), None);
        assert_eq!(whole(f64::INFINITY), None);
    }

    #[test]
    fn a_timer_is_at_most_what_set_timeout_takes() {
        assert_eq!(milliseconds(Duration::from_millis(1500)), 1500);
        assert_eq!(milliseconds(Duration::from_secs(u64::MAX / 2000)), i32::MAX);
    }
}
