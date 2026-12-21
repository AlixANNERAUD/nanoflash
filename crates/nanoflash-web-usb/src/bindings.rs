//! The WebUSB and timer APIs the transport calls, declared by hand: `web-sys` gates WebUSB
//! behind unstable APIs and would pull in `std`.
//!
//! Every call that the browser may refuse by throwing is declared with `catch`, so that a thrown
//! exception becomes an `Err` instead of unwinding through WebAssembly. Types are cast with
//! `unchecked_into`: test doubles of these objects are plain JavaScript objects.

use js_sys::{Function, Object, Promise};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    /// A `USBDevice` of WebUSB.
    pub type Device;

    /// Opens the device for the page.
    #[wasm_bindgen(method, catch)]
    pub fn open(this: &Device) -> Result<Promise, JsValue>;

    /// Releases the claimed interfaces and closes the device.
    #[wasm_bindgen(method, catch)]
    pub fn close(this: &Device) -> Result<Promise, JsValue>;

    /// Resets the device on the bus. The device may appear again as a new `USBDevice`.
    #[wasm_bindgen(method, catch)]
    pub fn reset(this: &Device) -> Result<Promise, JsValue>;

    /// Selects the configuration with this `bConfigurationValue`.
    #[wasm_bindgen(method, catch, js_name = selectConfiguration)]
    pub fn select_configuration(this: &Device, value: u8) -> Result<Promise, JsValue>;

    /// Claims the interface with this number.
    #[wasm_bindgen(method, catch, js_name = claimInterface)]
    pub fn claim_interface(this: &Device, interface: u8) -> Result<Promise, JsValue>;

    /// Selects an alternate setting of a claimed interface.
    #[wasm_bindgen(method, catch, js_name = selectAlternateInterface)]
    pub fn select_alternate_interface(
        this: &Device,
        interface: u8,
        alternate: u8,
    ) -> Result<Promise, JsValue>;

    /// A control transfer that reads `length` bytes: `{ status, data }`, `data` a `DataView`.
    #[wasm_bindgen(method, catch, js_name = controlTransferIn)]
    pub fn control_transfer_in(
        this: &Device,
        setup: &Object,
        length: u16,
    ) -> Result<Promise, JsValue>;

    /// A control transfer that writes `data` (`undefined` for none): `{ status, bytesWritten }`.
    #[wasm_bindgen(method, catch, js_name = controlTransferOut)]
    pub fn control_transfer_out(
        this: &Device,
        setup: &Object,
        data: &JsValue,
    ) -> Result<Promise, JsValue>;

    /// A bulk or interrupt transfer that reads at most `length` bytes from the endpoint
    /// `endpoint` (its number, without the direction bit): `{ status, data }`, `data` a
    /// `DataView`.
    #[wasm_bindgen(method, catch, js_name = transferIn)]
    pub fn transfer_in(this: &Device, endpoint: u8, length: u32) -> Result<Promise, JsValue>;

    /// A bulk or interrupt transfer that writes `data` to the endpoint `endpoint`:
    /// `{ status, bytesWritten }`.
    #[wasm_bindgen(method, catch, js_name = transferOut)]
    pub fn transfer_out(this: &Device, endpoint: u8, data: &JsValue) -> Result<Promise, JsValue>;

    /// Clears the halt of the endpoint `endpoint` in the direction `"in"` or `"out"`.
    #[wasm_bindgen(method, catch, js_name = clearHalt)]
    pub fn clear_halt(this: &Device, direction: &str, endpoint: u8) -> Result<Promise, JsValue>;

    /// The USB vendor identifier.
    #[wasm_bindgen(method, getter, js_name = vendorId)]
    pub fn vendor_id(this: &Device) -> JsValue;

    /// The USB product identifier.
    #[wasm_bindgen(method, getter, js_name = productId)]
    pub fn product_id(this: &Device) -> JsValue;

    /// The serial number, `null` or `undefined` when the device has none.
    #[wasm_bindgen(method, getter, js_name = serialNumber)]
    pub fn serial_number(this: &Device) -> JsValue;

    /// Whether the page opened the device.
    #[wasm_bindgen(method, getter)]
    pub fn opened(this: &Device) -> JsValue;

    /// The selected configuration, `null` when none is selected.
    #[wasm_bindgen(method, getter)]
    pub fn configuration(this: &Device) -> JsValue;

    /// Every configuration of the device.
    #[wasm_bindgen(method, getter)]
    pub fn configurations(this: &Device) -> JsValue;

    /// The devices the page was granted, as an array of `USBDevice`.
    #[wasm_bindgen(catch, js_namespace = ["navigator", "usb"], js_name = getDevices)]
    pub fn get_devices() -> Result<Promise, JsValue>;

    /// Calls `handler` after `milliseconds`; returns the timer.
    #[wasm_bindgen(js_name = setTimeout)]
    pub fn set_timeout(handler: &Function, milliseconds: i32) -> JsValue;

    /// Calls `handler` with `argument` after `milliseconds`; returns the timer.
    #[wasm_bindgen(js_name = setTimeout)]
    pub fn set_timeout_with(handler: &Function, milliseconds: i32, argument: &JsValue) -> JsValue;

    /// Cancels a timer of `setTimeout`.
    #[wasm_bindgen(js_name = clearTimeout)]
    pub fn clear_timeout(id: &JsValue);

    /// The string form of any value, as `String(value)` gives it.
    #[wasm_bindgen(catch, js_name = String)]
    pub fn string(value: &JsValue) -> Result<alloc::string::String, JsValue>;
}
