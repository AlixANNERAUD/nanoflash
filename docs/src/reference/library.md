# Library

The crate `nanoflash` is the library behind the command and the browser package. It is `no_std`
with `alloc`, and it builds for `thumbv7em-none-eabihf` and `wasm32-unknown-unknown` with every
`no_std` feature. It is a facade over the crates of the library (see "Crates" below): depend on
`nanoflash` only. The API documentation is on [docs.rs](https://docs.rs/nanoflash). The library
builds with Rust 1.88 or later. Add the crate from crates.io:

```toml
[dependencies]
nanoflash = { version = "0.1", features = ["toml", "flash", "espressif", "native"] }
```

## Features

No feature is enabled by default. Every feature only adds code.

| Feature | Enables | Needs `std` |
| --- | --- | --- |
| `toml` | Reading layout files and board manifests from TOML. | no |
| `json` | Reading board manifests from JSON, and esp-web-tools manifests. | no |
| `table-espressif` | The Espressif partition table writer. | no |
| `table-mbr` | The MBR writer. | no |
| `table-linker` | The linker regions and Rust constants writer. | no |
| `flash` | The backend interface, its errors and progress events, image preparation and checks, shared by every protocol. Implies `toml` and `table-espressif`. | no |
| `espressif` | The Espressif ROM loader backend. Implies `flash`. | no |
| `espressif-stub` | Espressif's flasher stubs (esp-flasher-stub v1.4.1, Apache-2.0 OR MIT, about 57 KB) for every supported chip except the ESP32-P4, and their loading into RAM. The read of the backend uses them, unless the option `no_stub` of `EspressifOptions` (`BackendOptions::no_stub`) is set. The WebAssembly modules of the browser package leave them out. Implies `espressif`. | no |
| `samba` | The SAM-BA backend of the Arduino Nano 33 BLE and SAMD21 boards. Implies `flash`. | no |
| `avr` | The STK500v1, STK500v2, AVR109 and JTAG2UPDI backends of Arduino's AVR boards. Implies `flash`. | no |
| `stm32-serial` | The backend of the serial bootloader in the ROM of an STM32 (AN3155), over `SerialPort`. Implies `flash`. | no |
| `elf` | Reading the loadable segments of ELF images, over the `object` crate. Implies `flash`. | no |
| `uf2` | The UF2 file format: an encoder and a decoder for UF2 files, the table of chip families, the information file of a UF2 bootloader and the traits of its drive. Image preparation reads UF2 images. Implies `flash`. | no |
| `dfu` | The USB DFU engine (DFU 1.1 and DfuSe) and the orchestration over a USB device: `flash_usb`, `read_usb` and `detect_usb`. Implies `flash`. | no |
| `picoboot` | The PICOBOOT backend of the RP2040 and the RP2350 and its orchestration over a USB device: `flash_usb`, `read_usb`, `detect_usb` and `detect_picoboot`. UF2 images also need `uf2`. Implies `flash`. | no |
| `flip` | The FLIP v1 backend of Atmel AVR USB bridges, the ATmega16U2, and its orchestration over a USB device: `flash_usb`, `read_usb`, `detect_usb` and `detect_flip`. Implies `flash`. | no |
| `session` | Scripted serial sessions: send text, wait for a regular expression with a time limit, answer a prompt when the device is quiet. | no |
| `testing` | Transcript replay and recording transports, and `MemorySource`. With `dfu`, the simulator of a DFU device. With `picoboot`, the simulator of the boot ROM of an RP2040 or an RP2350. With `flip`, the simulator of an ATmega16U2 in FLIP DFU mode. With `stm32-serial`, the simulator of the serial bootloader of an STM32. With `session`, a fake device on a virtual clock. | no |
| `native` | The host serial port over the `serialport` crate, and port listing. | yes |
| `native-usb` | The USB transport of the host over the `nusb` crate (control and bulk transfers), and device listing. | yes |
| `web` | The serial port of the browser over Web Serial, through hand-written `wasm-bindgen` bindings, without `web-sys`. No `web_sys_unstable_apis` flag is needed downstream. | no |
| `web-usb` | The USB device of the browser over WebUSB (control and bulk transfers), through hand-written `wasm-bindgen` bindings, without `web-sys`. | no |
| `build` | Constants and linker regions for the `build.rs` of a firmware. Implies `toml`, `json`, `table-linker` and `cargo`. | yes |
| `cargo` | The board that `[package.metadata.nanoflash]` of a `Cargo.toml` names. Implies `toml`. | yes |

A function that needs a missing feature refuses with an error instead of failing to compile in
two places: `Backends::new` returns `protocol-not-enabled` for a protocol whose feature is off, and
image preparation returns `elf-not-enabled` for an ELF image without the `elf` feature, and
`image-rejected` for a UF2 image without the `uf2` feature.

## Modules

| Module | Feature | Crate | Role |
| --- | --- | --- | --- |
| `layout` | | `nanoflash-layout` | Layout files, their resolution and report. |
| `table` | `table-*` | `nanoflash-layout` | The table writers. |
| `quantity` | | `nanoflash-layout` | Sizes and offsets as integers, hexadecimal or numbers with a binary unit. |
| `manifest` | | `nanoflash-layout` | Board manifests (TOML, JSON) and esp-web-tools manifests (`json`). |
| `transport` | | `nanoflash-layout` | The `SerialPort`, `PortProvider`, `UsbDevice` and `UsbProvider` traits, the `Clock` trait, `DeviceFilter`, transport errors. |
| `backend`, `error` | `flash` | `nanoflash-backend`, `nanoflash-flash` | The `Backend` trait, progress events, the errors and their class. `Backends` is in `nanoflash-flash`. |
| `flash` | `flash` | `nanoflash-flash` | Board selection, image preparation and checks (Intel HEX for every protocol, ELF decoded into flat segments or built into Espressif application images by the image source), the flash, read and detect orchestration, `image_build`, and with `uf2`: UF2 images, `image_build_uf2` and `flash_uf2` (a UF2 drive, outside the `Backend` trait), `touch_for_volume`; with `dfu`, `picoboot` or `flip`: `flash_usb`, `read_usb` and `detect_usb` (a USB device, with the partition-versus-page check after the connection); with `picoboot` or `flip`: `detect_picoboot` or `detect_flip`. |
| `espressif` | `espressif` | `nanoflash-espressif` | The ROM loader backend: SLIP, commands, chip table, resets, writes, reads, the loading of a flasher stub into RAM and the read through it (the stubs with `espressif-stub`). |
| `samba` | `samba` | `nanoflash-samba` | The SAM-BA backend of Arduino's bootloaders: the ASCII commands with Arduino's `X`, `Y` and `Z`, the chip families, writes and CRC-16 checks. |
| `avr` | `avr` | `nanoflash-avr` | The AVR backend: the chip table, the commands of the STK500v1 (Optiboot, ATmegaBOOT), STK500v2 (Mega 2560) and AVR109 (Caterina) bootloaders and the JTAG2UPDI bridge of the Nano Every, page writes and read-back checks, and the erase order of the Mega 2560. |
| `stm32_serial` | `stm32-serial` | `nanoflash-stm32-serial` | The backend of the serial bootloader of an STM32: `Stm32SerialBackend`, which implements `Backend`, and the table of chips `CHIPS`. |
| `uf2` | `uf2` | `nanoflash-uf2` | The UF2 file format: `encode` and `decode` for the blocks of a file, the table of chip families, `BootloaderInformation` (`INFO_UF2.TXT`), and the traits `Volume` and `VolumeProvider`. |
| `dfu` | `dfu` | `nanoflash-dfu` | The USB DFU engine over `UsbDevice` and `UsbProvider`: the descriptors, the DfuSe memory layout, the requests and `DfuBackend`, which implements `Backend`. |
| `picoboot` | `picoboot` | `nanoflash-picoboot` | The PICOBOOT backend over the bulk transfers of a `UsbDevice`: `PicobootBackend`, which implements `Backend`, and the constants of the interface and of the flash. |
| `flip` | `flip` | `nanoflash-flip` | The FLIP v1 backend of the ATmega16U2 over `UsbDevice`: `FlipBackend`, which implements `Backend`, the commands of doc7618 and the flash page checks. |
| `session` | `session` | `nanoflash-session` | Scripted serial sessions: `Session`, `Pattern`, `Match`, `Receiver` and the errors of a session. See [Sessions](#sessions). |
| `native` | `native` | `nanoflash-native` | The host serial port over `serialport`, and `SystemClock`. |
| `native_usb` | `native-usb` | `nanoflash-native-usb` | The USB transport of the host over `nusb`: `NativeUsbDevice`, `NativeUsbProvider` and `list_devices`. |
| `web` | `web` | `nanoflash-web-serial` | The serial port of the browser over Web Serial, the provider that finds a device again among the granted ports, and `BrowserClock`. |
| `web_usb` | `web-usb` | `nanoflash-web-usb` | The USB device of the browser over WebUSB (control and bulk transfers), and the provider that finds a device again among the granted devices. |
| `testing` | `testing` | `nanoflash-testing`, `nanoflash-flash` | Transcript replay and recording for serial and USB sessions, `MemorySource` (with `flash`), `FakeVolume` and `FakeVolumeProvider` (with `uf2`), `DfuSimulator` (with `dfu`), `PicobootSimulator` (with `picoboot`), `FlipSimulator` (with `flip`), `Stm32SerialSimulator` (with `stm32-serial`), `TimedPort` and `VirtualClock` (with `session`). |
| `build` | `build` | `nanoflash-build` | Constants and linker regions for a `build.rs`, from a layout file or from the board of the package, and a whole `memory.x`. See [Build and cargo features](build-and-cargo.md). |
| `cargo` | `cargo` | `nanoflash-build` | Finding the package from the Cargo variables or the working directory, reading the metadata, the layout of a board manifest. |

## Crates

The facade `nanoflash` re-exports each module at its path. Each feature of `nanoflash` adds the
crates it needs and the same feature of each crate. The crates have the version of `nanoflash`.
[How it works](../explanation/how-it-works.md#the-crates) gives the reason for each boundary.

One part of the crates is not re-exported: the module `touch` of `nanoflash-backend` (its feature
`touch`, which `samba` and `avr` enable). It has the 1200-baud touch that SAM-BA and AVR109 share,
and the bootloader device to wait for after it.

## Transport traits

```rust
pub trait SerialPort {
    /// Waits up to `timeout`; returns 0 when nothing arrived.
    async fn read(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize, TransportError>;
    async fn write(&mut self, data: &[u8]) -> Result<(), TransportError>;
    async fn set_baud_rate(&mut self, baud_rate: u32) -> Result<(), TransportError>;
    /// The default accepts `Parity::None` only.
    async fn set_parity(&mut self, parity: Parity) -> Result<(), TransportError>;
    async fn set_signals(&mut self, signals: Signals) -> Result<(), TransportError>; // DTR, RTS
    async fn sleep(&mut self, duration: Duration);
    fn identity(&self) -> Option<UsbIdentity>; // vendor, product, serial number
}

/// Finds or opens a port again, for resets that change the USB device (1200-baud touch,
/// USB-Serial-JTAG).
pub trait PortProvider {
    type Port: SerialPort;
    async fn open(&mut self, filter: &DeviceFilter, baud_rate: u32, timeout: Duration) -> Result<Self::Port, TransportError>;
    /// How long to wait for Caterina after a touch; 7 s by default.
    fn caterina_reopen_timeout(&self) -> Duration;
}
```

The traits of USB devices are in the same module. They carry control transfers and bulk
transfers. A backend reads the descriptors itself with `GET_DESCRIPTOR`, so that the same code
runs natively and in the browser. It finds the addresses of the bulk endpoints in the
configuration descriptor. The bulk transfers have default implementations that fail, so that a
transport without them still compiles. One bulk transfer holds at most `MAXIMUM_BULK_LENGTH`
(65536) bytes.

```rust
pub trait UsbDevice {
    /// Fills the start of `buffer`; returns the number of bytes that the device sent. A stall is
    /// `TransportError::Stall`.
    async fn control_in(&mut self, request: ControlRequest, buffer: &mut [u8], timeout: Duration) -> Result<usize, TransportError>;
    async fn control_out(&mut self, request: ControlRequest, data: &[u8], timeout: Duration) -> Result<(), TransportError>;
    /// Claims the interface and selects its alternate setting.
    async fn select_interface(&mut self, interface: u8, alternate: u8) -> Result<(), TransportError>;
    /// Resets the device on the bus; it can appear again as a new device.
    async fn reset(&mut self) -> Result<(), TransportError>;
    /// Sends `data` to a bulk OUT endpoint of the claimed interface; no data is a zero-length
    /// packet.
    async fn bulk_out(&mut self, endpoint: u8, data: &[u8], timeout: Duration) -> Result<(), TransportError>;
    /// Reads from a bulk IN endpoint until a short packet or a full buffer.
    async fn bulk_in(&mut self, endpoint: u8, buffer: &mut [u8], timeout: Duration) -> Result<usize, TransportError>;
    /// Clears the halt of an endpoint, on the device and on the host.
    async fn clear_halt(&mut self, endpoint: u8) -> Result<(), TransportError>;
    /// Whether a bulk transfer that passed its timeout is still pending in the host (WebUSB).
    fn has_pending_transfer(&self) -> bool;
    async fn sleep(&mut self, duration: Duration);
    fn identity(&self) -> UsbIdentity;
}

/// Finds or opens a USB device again, for resets after which the device is a new one.
pub trait UsbProvider {
    type Device: UsbDevice;
    async fn open(&mut self, filter: &UsbFilter, timeout: Duration) -> Result<Self::Device, TransportError>;
}
```

`UsbFilter` is a `DeviceFilter` and, optionally, an `InterfaceFilter`: a class, and a subclass and
a protocol when they are set. Build them with `UsbFilter::new(device).with_interface(...)` and
`InterfaceFilter::new(class).with_subclass(...).with_protocol(...)`. The three types
`UsbInterface`, `InterfaceFilter` and `UsbFilter` are `#[non_exhaustive]`, so that a later field
does not break a caller. A vendor has devices of several kinds, so the provider skips a device
that has no such interface: an ST-Link and the DFU mode of an STM32 chip have the vendor `0x0483`,
and DFU is the class `0xfe` with the subclass `0x01`. The protocol tells the runtime interface of
an application (`0x01`) from the interface of the DFU mode (`0x02`), which can be listed with the
same identity for a short time after a detach. The interfaces of a device are those of its active
configuration, with the first alternate setting of each, as `nusb` gives them (Linux: the sysfs
tree, with the current alternate setting; Windows: the configuration descriptor; macOS: the
interface children in IOKit).

`ControlRequest` holds the kind (`Standard`, `Class` or `Vendor`), the recipient (`Device`,
`Interface`, `Endpoint` or `Other`), `request`, `value` and `index`. The direction is the function
that sends it, and the length is the length of the buffer.

A `Clock` gives the time to code that bounds a wait by the time that passed. A read of a
`SerialPort` has its own time limit, but a loop of reads that return text at once has none. The
caller gives the clock: `SystemClock` (`native`), `BrowserClock` (`web`) or `VirtualClock`
(`testing` with `session`).

```rust
pub trait Clock {
    /// The time since an origin that does not change. It never goes back.
    fn now(&self) -> Duration;
}
```

Public traits with `async fn` carry `#[allow(async_fn_in_trait)]` and have no `Send` bound,
because browser APIs are single-threaded.

## Sessions

The feature `session` adds `nanoflash::session`. A `Session` owns a `SerialPort` and a `Clock`:

```rust
use nanoflash::session::{Pattern, Session};
use nanoflash::transport::Duration;

let mut session = Session::new(port, clock);
let login = Pattern::new("login: ")?;
session
    .answer_when_quiet(&login, "root\r", Duration::from_millis(500), Duration::from_secs(30))
    .await?;
let found = session
    .expect(&Pattern::new(r"version (\d+\.\d+)\r\n")?, Duration::from_secs(5))
    .await?;
// `found.before` is the text before the match, `found.matched` the match and
// `found.groups` the groups of the pattern.
```

| Item | Behaviour |
| --- | --- |
| `Pattern::new(text)` | Compiles a regular expression with the crate `regex-automata`. The pattern matches bytes. `.` matches any byte but `\n`. `\d`, `\w`, `\s` and `\b` are ASCII classes, and a class with a non-ASCII character, such as `[é]`, is refused. A literal non-ASCII character outside a class matches its UTF-8 bytes. Look-around and back references are not supported. The compiled size and the nesting of groups are bounded, so a pattern from an untrusted script cannot use much memory. A search takes time proportional to the size of the text times the size of the pattern at the most. |
| `Session::send(text)`, `send_bytes(bytes)` | Write to the port. |
| `Session::expect(pattern, timeout)` | Reads until the pattern matches the text that waits. The match is the first one. The text up to its end leaves the buffer, so the next call starts after it. The result holds the text before the match, the match and its groups. |
| `Session::answer_when_quiet(pattern, answer, quiet, timeout)` | Waits until the device has sent nothing for `quiet`, then sends `answer` if the last text of the device is a prompt. See the rules below. |

The bytes of the device are decoded as UTF-8 in the result, and a byte that is not valid becomes
U+FFFD. The session reads the port only inside these two calls. Between two calls the operating
system or the browser keeps the bytes of the device.

**Time limits.** Every wait is bounded by `timeout`, which the clock measures. The limit holds when
the device sends text that does not match. A wait with `timeout` zero looks at the text that waits
once. A clock that does not move while the port returns ends the wait with `ClockStopped`: after 1000
reads with no data, or after 10000 reads with data.

**The buffer.** A session keeps at most `SessionOptions::buffer_limit` bytes (default 64 KiB,
between 1 KiB and 16 MiB). When more bytes come, the session drops the oldest bytes first and
counts them (`Session::dropped`). A pattern is searched in all the bytes that wait each time that
bytes arrive. A match is missed only when it starts in dropped bytes: when it is longer than the
limit minus one read of 4096 bytes.

**Partial reads.** A pattern can match a part of a text that the device has not finished to send.
`version (\d+\.\d+)` can return `1.1` while the device sends `1.12`, and `$` means the end of the
text received so far. Match a delimiter after the value, such as `version (\d+\.\d+)\r\n`.

**The quiet helper.** The helper is for a device that sends text for an unknown time, such as the
boot messages of a board. An answer that the host sends early is lost, or it answers a prompt that
is gone. The rules are:

1. The helper sends nothing while the device is not quiet. The quiet time counts from the latest of
   the start of the call, the last send and the last byte that the device sent. A send is always
   before the call. So the helper observes a silence of `quiet` through its own reads, after the
   call started. It answers only after a read that returned no data. Text that waits in the port,
   such as the reply to the last send, is read first. Time between two calls is never quiet time.
   The call still ends at `timeout`, so a `timeout` that is not longer than `quiet` almost never
   gives an answer.
2. The prompt is the last match of the pattern in the text that waits, and only ASCII white space
   may follow it. When the device printed other text after the prompt, the prompt is stale. The
   helper does not answer it and waits for the device to print a prompt again.
3. The helper answers once. All the text that waited leaves the buffer. The same prompt is not
   answered again, and an earlier prompt in the same text is not answered at all.

`quiet` must be longer than the longest pause of the device while it is not at its prompt. If
the device prints a prompt, stays quiet for longer than `quiet` and prints a second prompt, the
helper answers the first one when it is quiet, and a second call answers the second one.

**Errors.** `session::Error` is not `nanoflash::Error`, and has no class. `Timeout` names the
pattern, gives the limit in milliseconds and shows the last text that did not match (at most 512
bytes, with `...` at the start when the text is longer). `Disconnected` names the pattern that the
session waited for, if there was one, and shows the same text. See [Errors and
warnings](errors.md#session-errors).

**`Receiver`.** The part of a session that does no input or output: the bounded buffer, `find`
(the rule of `expect`) and `prompt` (the rule of `answer_when_quiet`). The caller gives the bytes
and the time. The command `nanoflash run --expect` uses it inside the loop of the monitor.

## Backend trait

```rust
pub trait Backend {
    async fn connect(&mut self) -> Result<ChipInformation, Error>; // reset into the bootloader, detect
    async fn erase(&mut self, region: Region, progress: &mut dyn Progress) -> Result<(), Error>;
    async fn write(&mut self, segments: &[Segment<'_>], progress: &mut dyn Progress) -> Result<(), Error>;
    async fn verify(&mut self, segments: &[Segment<'_>], progress: &mut dyn Progress) -> Result<(), Error>;
    async fn reset_to_application(&mut self) -> Result<(), Error>;
    /// Streams a region of the flash to the sink, chunk by chunk; a backend without a read command
    /// returns `ReadNotSupported`, which names its protocol.
    async fn read(&mut self, region: Region, sink: &mut dyn ReadSink, progress: &mut dyn Progress) -> Result<(), Error>;
    /// The whole flash in the order that `flash` sends it, before the first erase; `Ok` by default.
    fn check_plan(&self, erase_all: Option<Region>, erases: &[Region], segments: &[Segment<'_>]) -> Result<(), Error>;
}
```

`ChipInformation`, which `connect` returns, gives the protocol, the chip, the flash size, the
secure download mode, the USB identity, `writable_from` (the lowest offset that the bootloader
writes), `writable_to` (the end of the flash that the bootloader writes) and `erases_to_end`.

## Hooks of the caller

| Trait | Role |
| --- | --- |
| `ImageSource` | Reads the bytes of an image: files natively, `fetch` in the browser. With the `elf` feature, `application_image` builds the Espressif application image of an ELF file; the default refuses (`application-image`). |
| `ImageVerifier` | Called after the SHA-256 check, for signatures or anything else. `()` accepts every image. |
| `Progress` | Receives the progress events: stage, offset, bytes done and total. `flash_changing` is called once, after every check and before the first command that erases or writes the flash. |
| `ReadSink` | Receives the chunks of a flash read, with their offsets. A closure `FnMut(u64, &[u8]) -> Result<(), String>` is one. A refusal stops the read (`read-output`). |

## Enums that can grow

A later release can add a variant to the enums that the library marks with `#[non_exhaustive]`.
Such an addition is not a breaking change. A `match` on one of these enums in another crate needs
a wildcard arm (`_ =>`). For an unknown error, use its `Display` text. The attribute is on the
enum and not on its variants, so you can still build every variant.

These enums are `#[non_exhaustive]`:

- Errors and warnings: `Error`, `ErrorClass`, `TransportError`, `LayoutError`, `ManifestError`,
  `TableError`, `IntelHexError`, `ElfError`, `BuildError`, `PackageError` and `Warning`.
- Progress: `Stage`.
- Formats of the layout file and of the manifest: `Role`, `Size`, `Protocol`, `ResetSequence`,
  `ImageTarget` and `EraseTarget`.
- Images and reads: `SourceFormat`, `ImagePlacement` and `ReadRange`.
- Backends and chips: `Backends` and `espressif::Chip`.
- Transcripts: `Event` and `OpenFailure`.

These enums stay exhaustive, because the cases are fixed by their meaning: `HostToken` and
`EspressifValue`. Structs stay exhaustive too, so you can build them with a struct literal. The one
exception is `build::Generated`, which is `#[non_exhaustive]`.

## Invariants

- No panic on any input or device answer: checked arithmetic for every offset and size (`u64`), no
  indexing that can fail, no `unwrap` outside tests, fallible allocation for buffers sized by the
  input.
- Every loop that waits on a device is bounded: attempt counts, inactivity timeouts passed to
  `SerialPort::read`, byte budgets.
- `#![forbid(unsafe_code)]` in every crate.
- The library is `#![no_std]` with `extern crate alloc`. Only the `build`, `cargo`, `native` and
  `native-usb` features enable `std`: they add `nanoflash-build`, `nanoflash-native` and
  `nanoflash-native-usb`, the only crates of the library that need it.
- Features only add code. `default = []`. A function that needs a missing feature returns an
  error (for example `ProtocolNotEnabled`).
