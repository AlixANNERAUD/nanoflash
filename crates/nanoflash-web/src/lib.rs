//! The WebAssembly modules of the nanoflash web package.
//!
//! Every module exports `checkLayout` and `writeLayout`; with the feature of a backend
//! (`espressif`, `samba`, or `avr` for STK500v1, STK500v2, AVR109 and JTAG2UPDI, or
//! `stm32-serial` for the serial bootloader in the ROM of an STM32), it also exports `flash` and
//! `detect`, which run that backend over Web Serial. The module with the feature `uf2` has no
//! backend: it exports `buildUf2`, which builds a UF2 file for the user to copy to the drive of a
//! UF2 bootloader. The modules with the feature `dfu` (USB DFU, the system bootloader of an STM32
//! chip), `picoboot` (the boot ROM of an RP2040 or an RP2350) and `flip` (FLIP v1, the DFU bootloader
//! of an ATmega16U2 USB bridge) export `flash` and `detect` over WebUSB: they take a `USBDevice`
//! where the other modules take a `SerialPort`. Values cross as plain JavaScript objects in the
//! serde form of the library (snake_case fields, kebab-case `kind`). A failure is thrown as the
//! serde form of a [`nanoflash::Error`] with its `message` (the text to show) and its `class`
//! (`input`, `device` or `verification`); a malformed argument of these functions is
//! `{ kind: "invalid-argument", message, class: "input" }`.

#![forbid(unsafe_code)]

use js_sys::JSON;
use nanoflash::Error;
use nanoflash::layout::{ImageSize, Layout, LayoutErrors};
use nanoflash::quantity;
use nanoflash::table::{espressif, linker, mbr};
use serde::Serialize;
use serde_json::{Map, Value};
use wasm_bindgen::prelude::*;

/// A JSON value as a JavaScript value.
fn to_js(value: &Value) -> JsValue {
    // The text of a `Value` is always valid JSON.
    JSON::parse(&value.to_string()).unwrap_or(JsValue::NULL)
}

/// A serializable value as a JavaScript value.
fn serialized(value: &impl Serialize) -> JsValue {
    to_js(&serde_json::to_value(value).unwrap_or(Value::Null))
}

/// An error of the library as the JavaScript value thrown: its serde form, its `message` and its
/// `class`. A variant with a `message` field of its own takes the full text instead, which
/// includes it.
fn failure(error: &Error) -> JsValue {
    to_js(&Value::Object(error_fields(error)))
}

/// A failure of a flash, which also tells whether the flash erased or wrote anything.
#[cfg(any(
    feature = "espressif",
    feature = "samba",
    feature = "avr",
    feature = "stm32-serial",
    feature = "dfu",
    feature = "picoboot",
    feature = "flip"
))]
fn flash_failure(error: &Error, flash_changed: bool) -> JsValue {
    let mut fields = error_fields(error);
    fields.insert("flash_changed".into(), Value::Bool(flash_changed));
    to_js(&Value::Object(fields))
}

fn error_fields(error: &Error) -> Map<String, Value> {
    let mut fields = match serde_json::to_value(error) {
        Ok(Value::Object(fields)) => fields,
        _ => Map::new(),
    };
    fields.insert("message".into(), Value::String(error.to_string()));
    fields.insert(
        "class".into(),
        serde_json::to_value(error.class()).unwrap_or(Value::Null),
    );
    fields
}

/// A malformed argument, such as options that are not the expected JSON.
fn invalid_argument(message: String) -> JsValue {
    let mut fields = Map::new();
    fields.insert("kind".into(), Value::String("invalid-argument".into()));
    fields.insert("message".into(), Value::String(message));
    fields.insert("class".into(), Value::String("input".into()));
    to_js(&Value::Object(fields))
}

/// The flash size `text` (`"16777216"`, `"16 MiB"`), when given.
fn flash_size(text: Option<String>) -> Result<Option<u64>, JsValue> {
    text.map(|text| {
        quantity::parse(&text).map_err(|error| {
            invalid_argument(format!("the flash size \"{text}\" is invalid: {error}"))
        })
    })
    .transpose()
}

/// Reads the layout file `text`, named `name` in messages.
fn read(text: &str, name: &str) -> Result<Layout, JsValue> {
    Layout::from_toml(text).map_err(|error| {
        failure(&Error::LayoutFile {
            path: name.into(),
            message: error.message,
        })
    })
}

/// A layout error as the JavaScript value thrown.
fn layout_failure(LayoutErrors(errors): LayoutErrors) -> JsValue {
    failure(&Error::Layout { errors })
}

/// Checks the layout file `text` (TOML), named `name` in messages, with the sizes of the images
/// in `images` (JSON `[{ "partition": "application", "size": 1024 }]`); returns the report of
/// every partition. `flash_size` resolves a layout with `size = "detect"` for that flash; the
/// images are still checked against its minimum, the size `flash` enforces.
#[wasm_bindgen(js_name = checkLayout)]
pub fn check_layout(
    text: &str,
    images: &str,
    name: &str,
    flash_size: Option<String>,
) -> Result<JsValue, JsValue> {
    let flash_size = self::flash_size(flash_size)?;
    let layout = read(text, name)?;
    let images: Vec<ImageSize> = serde_json::from_str(images).map_err(|error| {
        invalid_argument(format!(
            "the image sizes are not a JSON array of {{\"partition\", \"size\"}}: {error}"
        ))
    })?;
    let report = |size| {
        layout
            .resolve_for(size)
            .and_then(|resolved| resolved.report(&images))
            .map_err(layout_failure)
    };
    let mut checked = report(None)?;
    if flash_size.is_some() {
        checked = report(flash_size)?;
    }
    Ok(serialized(&checked))
}

/// Writes what `format` names for the layout file `text` (TOML), named `name` in messages: the
/// `espressif` or `mbr` partition table, the `linker` memory regions or the Rust `constants`.
/// `flash_size` resolves a layout with `size = "detect"` for that flash.
#[wasm_bindgen(js_name = writeLayout)]
pub fn write_layout(
    text: &str,
    format: &str,
    name: &str,
    flash_size: Option<String>,
) -> Result<Vec<u8>, JsValue> {
    if !matches!(format, "espressif" | "mbr" | "linker" | "constants") {
        return Err(invalid_argument(format!(
            "unknown layout output \"{format}\": expected espressif, mbr, linker or constants"
        )));
    }
    let flash_size = self::flash_size(flash_size)?;
    let resolved = read(text, name)?
        .resolve_for(flash_size)
        .map_err(layout_failure)?;
    match format {
        "espressif" => espressif::write(&resolved),
        "mbr" => mbr::write(&resolved).map(|table| table.to_vec()),
        "linker" => linker::memory_regions(&resolved).map(String::into_bytes),
        _ => linker::rust_constants(&resolved).map(String::into_bytes),
    }
    .map_err(|error| failure(&Error::Table { error }))
}

#[cfg(any(
    feature = "espressif",
    feature = "samba",
    feature = "avr",
    feature = "stm32-serial",
    feature = "uf2",
    feature = "dfu",
    feature = "picoboot",
    feature = "flip"
))]
mod source {
    //! Reading the files of a manifest through a JavaScript function.

    use js_sys::{ArrayBuffer, Function, Promise, Reflect, Uint8Array};
    use nanoflash::flash::ImageSource;
    use wasm_bindgen::prelude::*;
    use wasm_bindgen_futures::JsFuture;

    #[wasm_bindgen]
    extern "C" {
        /// The string form of any value, as `String(value)` gives it.
        #[wasm_bindgen(catch, js_name = String)]
        fn string(value: &JsValue) -> Result<String, JsValue>;
    }

    /// What a JavaScript error says: its `message`, else its string form.
    pub(crate) fn describe(error: &JsValue) -> String {
        let message = if error.is_object() {
            Reflect::get(error, &"message".into()).ok()
        } else {
            None
        };
        if let Some(message) = message.and_then(|message| message.as_string()) {
            return message;
        }
        if let Some(text) = error.as_string() {
            return text;
        }
        string(error).unwrap_or_else(|_| "an unknown error".to_string())
    }

    /// Reads the files of a manifest through a JavaScript function `path => Promise<Uint8Array>`.
    pub(crate) struct JsImageSource {
        pub(crate) read_file: Function,
    }

    impl ImageSource for JsImageSource {
        async fn read(&mut self, path: &str) -> Result<Vec<u8>, String> {
            let returned = self
                .read_file
                .call1(&JsValue::NULL, &JsValue::from_str(path))
                .map_err(|error| describe(&error))?;
            let value = JsFuture::from(Promise::resolve(&returned))
                .await
                .map_err(|error| describe(&error))?;
            let bytes = if value.is_instance_of::<ArrayBuffer>() {
                Uint8Array::new(&value)
            } else {
                value
                    .dyn_into::<Uint8Array>()
                    .map_err(|_| "the file was not read as a Uint8Array".to_string())?
            };
            let length = bytes.length() as usize;
            let mut buffer = Vec::new();
            buffer
                .try_reserve_exact(length)
                .map_err(|_| format!("there is not enough memory for its {length} bytes"))?;
            // Within the capacity just reserved: no allocation.
            buffer.resize(length, 0);
            bytes.copy_to(&mut buffer);
            Ok(buffer)
        }
    }
}

#[cfg(any(
    feature = "espressif",
    feature = "samba",
    feature = "avr",
    feature = "stm32-serial",
    feature = "dfu",
    feature = "picoboot",
    feature = "flip"
))]
mod session {
    //! What the functions `flash` and `detect` of every backend share: the options, the progress
    //! callback and the report.

    use js_sys::{Function, Object, Reflect};
    use nanoflash::backend::{Progress, ProgressEvent};
    use nanoflash::flash::FlashReport;
    use serde::Deserialize;
    use serde_json::Value;
    use wasm_bindgen::prelude::*;

    use super::{invalid_argument, serialized, to_js};

    /// The options `text` (JSON) of the function `function`.
    pub(crate) fn parse_options<T: for<'de> Deserialize<'de>>(
        text: &str,
        function: &str,
    ) -> Result<T, JsValue> {
        serde_json::from_str(text).map_err(|error| {
            invalid_argument(format!("the options of {function} are invalid: {error}"))
        })
    }

    /// Calls a JavaScript function with `{ stage, offset, done, total }` for every progress event
    /// and `{ message }` for every message. What the function throws is ignored.
    pub(crate) struct JsProgress {
        pub(crate) callback: Function,
        /// Whether a flash reached its first erase or write.
        pub(crate) flash_changed: bool,
    }

    impl Progress for JsProgress {
        fn report(&mut self, event: ProgressEvent) {
            let _ = self.callback.call1(&JsValue::NULL, &serialized(&event));
        }

        fn message(&mut self, text: &str) {
            let message = Object::new();
            let _ = Reflect::set(&message, &"message".into(), &JsValue::from_str(text));
            let _ = self.callback.call1(&JsValue::NULL, &message);
        }

        fn flash_changing(&mut self) {
            self.flash_changed = true;
        }
    }

    /// The report of a flash, each warning with its `message`.
    pub(crate) fn report(report: &FlashReport) -> JsValue {
        let mut value = serde_json::to_value(report).unwrap_or(Value::Null);
        if let Some(Value::Array(warnings)) = value.get_mut("warnings") {
            for (warning, source) in warnings.iter_mut().zip(&report.warnings) {
                if let Value::Object(fields) = warning {
                    fields.insert("message".into(), Value::String(source.to_string()));
                }
            }
        }
        to_js(&value)
    }
}

#[cfg(any(
    feature = "espressif",
    feature = "samba",
    feature = "avr",
    feature = "stm32-serial"
))]
mod device {
    //! Flashing and detecting over Web Serial.

    use js_sys::Function;
    use nanoflash::Error;
    use nanoflash::flash::{BackendOptions, ExpectedPartitionTable, FlashOptions, Hooks};
    use nanoflash::manifest::{Manifest, Protocol};
    use nanoflash::web::{WebPortProvider, WebSerialPort, close_port};
    use serde::Deserialize;
    use wasm_bindgen::prelude::*;

    use super::session::{JsProgress, parse_options, report};
    use super::source::JsImageSource;
    use super::{failure, flash_failure, serialized};

    /// The baud rate the port is opened at: the one Espressif's ROM loaders start at, which
    /// Arduino's SAM-BA bootloaders also use.
    const INITIAL_BAUD_RATE: u32 = 115_200;

    /// The options of `flash`, as JSON.
    #[derive(Deserialize)]
    #[serde(default, deny_unknown_fields)]
    struct WebFlashOptions {
        board_identifier: Option<String>,
        erase_all: bool,
        verify: bool,
        baud_rate: Option<u32>,
    }

    impl Default for WebFlashOptions {
        fn default() -> Self {
            WebFlashOptions {
                board_identifier: None,
                erase_all: false,
                verify: true,
                baud_rate: None,
            }
        }
    }

    /// The options of `detect`, as JSON. Detecting keeps the baud rate of the bootloader, so
    /// there is none to choose.
    #[derive(Default, Deserialize)]
    #[serde(default, deny_unknown_fields)]
    struct WebDetectOptions {
        protocol: Option<Protocol>,
    }

    /// Opens `port`, the `SerialPort` given by the page.
    async fn open(port: &JsValue) -> Result<WebSerialPort, Error> {
        WebSerialPort::open(port.clone(), INITIAL_BAUD_RATE)
            .await
            .map_err(|error| Error::from(error).during(|| "opening the port".into()))
    }

    /// Closes the port of the page and every port the provider opened, whatever their state: the
    /// next attempt must find them closed.
    async fn close(port: &JsValue, provider: &WebPortProvider) {
        for handle in core::iter::once(port.clone()).chain(provider.opened()) {
            // Closing waits a few seconds at most; a port already closed refuses, which is fine.
            let _ = close_port(&handle).await;
        }
    }

    /// Flashes the board of `manifest` (JSON text) that the device on `port` is.
    ///
    /// `options` is `{"board_identifier": null, "erase_all": false, "verify": true,
    /// "baud_rate": null}`; `read_file(path)` gives the bytes of a file the manifest names, as
    /// written there; `progress` receives the events and messages. `partition_table` is the
    /// table that the chip must hold, at `partition_table_offset` or at the offset of ESP-IDF:
    /// it is an argument and not an option, which keeps the modules small. Returns the report of
    /// the flash. The port and every port opened on the way are closed before returning.
    #[wasm_bindgen]
    pub async fn flash(
        manifest: String,
        port: JsValue,
        options: String,
        read_file: Function,
        progress: Function,
        partition_table: Option<Vec<u8>>,
        partition_table_offset: Option<u32>,
    ) -> Result<JsValue, JsValue> {
        let manifest =
            Manifest::parse(&manifest).map_err(|error| failure(&Error::Manifest { error }))?;
        let options: WebFlashOptions = parse_options(&options, "flash")?;
        let options = FlashOptions {
            board_identifier: options.board_identifier,
            erase_all: options.erase_all,
            verify: options.verify,
            expect_partition_table: partition_table.map(|bytes| ExpectedPartitionTable {
                offset: partition_table_offset
                    .map_or(ExpectedPartitionTable::DEFAULT_OFFSET, u64::from),
                bytes,
            }),
            backend: BackendOptions {
                baud_rate: options.baud_rate,
                ..BackendOptions::default()
            },
        };
        let mut provider = WebPortProvider::new().await;
        let mut source = JsImageSource { read_file };
        let mut progress = JsProgress {
            callback: progress,
            flash_changed: false,
        };
        let outcome = async {
            let opened = open(&port).await?;
            let hooks = Hooks {
                source: &mut source,
                verifier: &mut (),
                progress: &mut progress,
            };
            nanoflash::flash::flash(&manifest, opened, &mut provider, hooks, &options).await
        }
        .await;
        close(&port, &provider).await;
        outcome
            .map(|flashed| report(&flashed))
            .map_err(|error| flash_failure(&error, progress.flash_changed))
    }

    /// Tells what chip the device on `port` is, then resets it into its application. An STM32 on
    /// its serial bootloader stays there.
    ///
    /// `options` is `{"protocol": null}`, or a protocol such as `"espressif"` when the USB
    /// identity of the port does not tell it. Returns the chip information. The port and every
    /// port opened on the way are closed before returning.
    #[wasm_bindgen]
    pub async fn detect(
        port: JsValue,
        options: String,
        progress: Function,
    ) -> Result<JsValue, JsValue> {
        let options: WebDetectOptions = parse_options(&options, "detect")?;
        let mut provider = WebPortProvider::new().await;
        let mut progress = JsProgress {
            callback: progress,
            flash_changed: false,
        };
        let outcome = async {
            let opened = open(&port).await?;
            nanoflash::flash::detect(opened, &mut provider, options.protocol, &mut progress).await
        }
        .await;
        close(&port, &provider).await;
        outcome
            .map(|chip| serialized(&chip))
            .map_err(|error| failure(&error))
    }
}

#[cfg(any(feature = "dfu", feature = "picoboot", feature = "flip"))]
mod usb {
    //! Flashing and detecting a USB DFU device, an RP2040 or an RP2350 over PICOBOOT, or an
    //! ATmega16U2 over FLIP, over WebUSB.

    use js_sys::Function;
    use nanoflash::Error;
    #[cfg(feature = "flip")]
    use nanoflash::flash::detect_flip;
    #[cfg(feature = "picoboot")]
    use nanoflash::flash::detect_picoboot;
    use nanoflash::flash::{BackendOptions, FlashOptions, Hooks, detect_usb, flash_usb};
    use nanoflash::manifest::{Manifest, Protocol};
    use nanoflash::transport::DeviceFilter;
    use nanoflash::web_usb::{WebUsbDevice, WebUsbProvider, close_device};
    use serde::Deserialize;
    use wasm_bindgen::prelude::*;

    use super::session::{JsProgress, parse_options, report};
    use super::source::JsImageSource;
    use super::{failure, flash_failure, serialized};

    /// The options of `flash`, as JSON. A USB device has no baud rate.
    #[derive(Deserialize)]
    #[serde(default, deny_unknown_fields)]
    struct WebFlashOptions {
        board_identifier: Option<String>,
        erase_all: bool,
        verify: bool,
    }

    impl Default for WebFlashOptions {
        fn default() -> Self {
            WebFlashOptions {
                board_identifier: None,
                erase_all: false,
                verify: true,
            }
        }
    }

    /// The options of `detect`, as JSON.
    #[derive(Default, Deserialize)]
    #[serde(default, deny_unknown_fields)]
    struct WebDetectOptions {
        /// The USB identities that the device shows in the DFU mode, for an application that
        /// `detect` detaches: `[{"vendor": "0x0483", "product": "0xdf11"}]`.
        bootloader_devices: Vec<DeviceFilter>,
        /// `"picoboot"` finds the interface of the boot ROM of an RP2040 or an RP2350
        /// whatever its USB identity is; `"flip"` requires the ATmega16U2 in FLIP DFU mode. Without a protocol,
        /// the USB identity tells it.
        protocol: Option<Protocol>,
    }

    /// Opens `device`, the `USBDevice` given by the page.
    async fn open(device: &JsValue) -> Result<WebUsbDevice, Error> {
        WebUsbDevice::open(device.clone())
            .await
            .map_err(|error| Error::from(error).during(|| "opening the device".into()))
    }

    /// Closes the device of the page and every device the provider opened, whatever their state:
    /// the next attempt must find them closed.
    async fn close(device: &JsValue, provider: &WebUsbProvider) {
        for handle in core::iter::once(device.clone()).chain(provider.opened()) {
            // Closing waits a few seconds at most; a device that left refuses, which is fine.
            let _ = close_device(&handle).await;
        }
    }

    /// Flashes the board of `manifest` (JSON text) that the USB device `device` is.
    ///
    /// `options` is `{"board_identifier": null, "erase_all": false, "verify": true}`;
    /// `read_file(path)` gives the bytes of a file the manifest names, as written there;
    /// `progress` receives the events and messages. The device is a `USBDevice` that the user
    /// chose with `navigator.usb.requestDevice`. Returns the report of the flash. The device and
    /// every device opened on the way are closed before returning.
    #[wasm_bindgen]
    pub async fn flash(
        manifest: String,
        device: JsValue,
        options: String,
        read_file: Function,
        progress: Function,
    ) -> Result<JsValue, JsValue> {
        let manifest =
            Manifest::parse(&manifest).map_err(|error| failure(&Error::Manifest { error }))?;
        let options: WebFlashOptions = parse_options(&options, "flash")?;
        let options = FlashOptions {
            board_identifier: options.board_identifier,
            erase_all: options.erase_all,
            verify: options.verify,
            expect_partition_table: None,
            backend: BackendOptions::default(),
        };
        let mut provider = WebUsbProvider::new().await;
        let mut source = JsImageSource { read_file };
        let mut progress = JsProgress {
            callback: progress,
            flash_changed: false,
        };
        let outcome = async {
            let opened = open(&device).await?;
            let hooks = Hooks {
                source: &mut source,
                verifier: &mut (),
                progress: &mut progress,
            };
            flash_usb(&manifest, opened, &mut provider, hooks, &options).await
        }
        .await;
        close(&device, &provider).await;
        outcome
            .map(|flashed| report(&flashed))
            .map_err(|error| flash_failure(&error, progress.flash_changed))
    }

    /// Tells what the USB device `device` is. Nothing is transferred.
    ///
    /// `options` is `{"bootloader_devices": [], "protocol": null}`. An RP2040 or an RP2350
    /// stays in BOOTSEL mode. A DFU device that runs its application is detached into the DFU mode to be
    /// identified, then reset into its application: its DFU identity is a device that the user has
    /// to choose again, so the detach needs `bootloader_devices` that the page was granted.
    /// Returns the chip information: the chip is `rp2040` or `rp2350` for PICOBOOT,
    /// `atmega16u2` for an ATmega16U2, `stm32` for a DfuSe device and `dfu` for a DFU 1.1 device. The device and
    /// every device opened on the way are closed before returning.
    #[wasm_bindgen]
    pub async fn detect(
        device: JsValue,
        options: String,
        progress: Function,
    ) -> Result<JsValue, JsValue> {
        let options: WebDetectOptions = parse_options(&options, "detect")?;
        let backend = BackendOptions {
            bootloader_devices: options.bootloader_devices,
            ..BackendOptions::default()
        };
        let mut provider = WebUsbProvider::new().await;
        let mut progress = JsProgress {
            callback: progress,
            flash_changed: false,
        };
        let outcome = async {
            let opened = open(&device).await?;
            match options.protocol {
                #[cfg(feature = "picoboot")]
                Some(Protocol::Picoboot) => detect_picoboot(opened, &mut progress).await,
                #[cfg(feature = "flip")]
                Some(Protocol::Flip) => detect_flip(opened, &mut progress).await,
                None | Some(Protocol::Dfu) => {
                    detect_usb(opened, &mut provider, &backend, &mut progress).await
                }
                Some(protocol) => Err(Error::ProtocolNotEnabled { protocol }),
            }
        }
        .await;
        close(&device, &provider).await;
        outcome
            .map(|chip| serialized(&chip))
            .map_err(|error| failure(&error))
    }
}

#[cfg(feature = "uf2")]
mod uf2 {
    //! Building a UF2 file, to copy to the drive of a UF2 bootloader.

    use js_sys::Function;
    use nanoflash::Error;
    use nanoflash::manifest::Manifest;
    use serde::Deserialize;
    use wasm_bindgen::prelude::*;

    use super::source::JsImageSource;
    use super::{failure, flash_size, invalid_argument};

    /// The options of `buildUf2`, as JSON.
    #[derive(Default, Deserialize)]
    #[serde(default, deny_unknown_fields)]
    struct BuildOptions {
        board_identifier: Option<String>,
        flash_size: Option<String>,
    }

    /// Builds the UF2 file of the board of `manifest` (JSON text) that `options` name.
    ///
    /// `options` is `{"board_identifier": null, "flash_size": null}`; `read_file(path)` gives the
    /// bytes of a file the manifest names, as written there. Returns the bytes of the file: the
    /// images of the board as blocks at the addresses of the family of its chip, and an erase
    /// entry as blocks of `0xFF`. The page offers it as a download, because a browser cannot
    /// write to the drive of a UF2 bootloader by itself.
    #[wasm_bindgen(js_name = buildUf2)]
    pub async fn build_uf2(
        manifest: String,
        options: String,
        read_file: Function,
    ) -> Result<Vec<u8>, JsValue> {
        let manifest =
            Manifest::parse(&manifest).map_err(|error| failure(&Error::Manifest { error }))?;
        let options: BuildOptions = serde_json::from_str(&options).map_err(|error| {
            invalid_argument(format!("the options of buildUf2 are invalid: {error}"))
        })?;
        let flash_size = flash_size(options.flash_size)?;
        let mut source = JsImageSource { read_file };
        nanoflash::flash::image_build_uf2(
            &manifest,
            options.board_identifier.as_deref(),
            &mut source,
            &mut (),
            flash_size,
        )
        .await
        .map_err(|error| failure(&error))
    }
}
