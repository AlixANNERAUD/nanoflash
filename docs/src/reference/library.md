# Library

The crate `nanoflash` is the library behind the command and the browser package. It is `no_std`
with `alloc`, and it builds for `thumbv7em-none-eabihf` and `wasm32-unknown-unknown` with every
`no_std` feature. The API documentation is on [docs.rs](https://docs.rs/nanoflash) once the crate
is published. Until then, add it from the repository:

```toml
[dependencies]
nanoflash = { git = "https://github.com/AlixANNERAUD/nanoflash", features = ["toml", "flash", "espressif", "native"] }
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
| `samba` | The SAM-BA backend of the Arduino Nano 33 BLE and SAMD21 boards. Implies `flash`. | no |
| `avr` | The STK500v1, STK500v2 and AVR109 backends of Arduino's AVR boards. Implies `flash`. | no |
| `elf` | Reading the loadable segments of ELF images, over the `object` crate. Implies `flash`. | no |
| `testing` | Transcript replay and recording transports, and `MemorySource`. | no |
| `native` | The host serial port over the `serialport` crate, and port listing. | yes |
| `web` | The serial port of the browser over Web Serial, through hand-written `wasm-bindgen` bindings, without `web-sys`. No `web_sys_unstable_apis` flag is needed downstream. | no |
| `build` | Constants and linker regions for the `build.rs` of a firmware. Implies `toml`, `json`, `table-linker` and `cargo`. | yes |
| `cargo` | The board that `[package.metadata.nanoflash]` of a `Cargo.toml` names. Implies `toml`. | yes |

A function that needs a missing feature refuses with an error instead of failing to compile in
two places: `Backends::new` returns `protocol-not-enabled` for a protocol whose feature is off, and
image preparation returns `elf-not-enabled` for an ELF image without the `elf` feature.

## Modules

| Module | Feature | Role |
| --- | --- | --- |
| `layout` | | Layout files, their resolution and report. |
| `table` | `table-*` | The table writers. |
| `quantity` | | Sizes and offsets as integers, hexadecimal or numbers with a binary unit. |
| `manifest` | | Board manifests (TOML, JSON) and esp-web-tools manifests (`json`). |
| `transport` | | The `SerialPort` and `PortProvider` traits, `DeviceFilter`, transport errors. |
| `backend`, `error` | `flash` | The `Backend` trait, progress events, the errors and their class. |
| `flash` | `flash` | Board selection, image preparation and checks (Intel HEX for every protocol, ELF decoded into flat segments or built into Espressif application images by the image source), the flash and detect orchestration, `image_build`. |
| `espressif` | `espressif` | The ROM loader backend: SLIP, commands, chip table, resets, writes. |
| `touch` | `samba` or `avr` | The 1200-baud touch that SAM-BA and AVR109 share, and the bootloader device to wait for after it. |
| `samba` | `samba` | The SAM-BA backend of Arduino's bootloaders: the ASCII commands with Arduino's `X`, `Y` and `Z`, the chip families, writes and CRC-16 checks. |
| `avr` | `avr` | The AVR backend: the chip table, the commands of the STK500v1 (Optiboot, ATmegaBOOT), STK500v2 (Mega 2560) and AVR109 (Caterina) bootloaders, page writes and read-back checks, and the erase order of the Mega 2560. |
| `native` | `native` | The host serial port over `serialport`. |
| `web` | `web` | The serial port of the browser over Web Serial, and the provider that finds a device again among the granted ports. |
| `testing` | `testing` | Transcript replay and recording, `MemorySource`. |
| `build` | `build` | Constants and linker regions for a `build.rs`, from a layout file or from the board of the package, and a whole `memory.x`. See [Build and cargo features](build-and-cargo.md). |
| `cargo` | `cargo` | Finding the package from the Cargo variables or the working directory, reading the metadata, the layout of a board manifest. |

## Transport traits

```rust
pub trait SerialPort {
    /// Waits up to `timeout`; returns 0 when nothing arrived.
    async fn read(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize, TransportError>;
    async fn write(&mut self, data: &[u8]) -> Result<(), TransportError>;
    async fn set_baud_rate(&mut self, baud_rate: u32) -> Result<(), TransportError>;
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

Public traits with `async fn` carry `#[allow(async_fn_in_trait)]` and have no `Send` bound,
because browser APIs are single-threaded.

## Backend trait

```rust
pub trait Backend {
    async fn connect(&mut self) -> Result<ChipInformation, Error>; // reset into the bootloader, detect
    async fn erase(&mut self, region: Region, progress: &mut dyn Progress) -> Result<(), Error>;
    async fn write(&mut self, segments: &[Segment<'_>], progress: &mut dyn Progress) -> Result<(), Error>;
    async fn verify(&mut self, segments: &[Segment<'_>], progress: &mut dyn Progress) -> Result<(), Error>;
    async fn reset_to_application(&mut self) -> Result<(), Error>;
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
| `Progress` | Receives the progress events: stage, offset, bytes done and total. |

## Invariants

- No panic on any input or device answer: checked arithmetic for every offset and size (`u64`), no
  indexing that can fail, no `unwrap` outside tests, fallible allocation for buffers sized by the
  input.
- Every loop that waits on a device is bounded: attempt counts, inactivity timeouts passed to
  `SerialPort::read`, byte budgets.
- `#![forbid(unsafe_code)]` in every crate.
- The library is `#![no_std]` with `extern crate alloc`. Only the `build`, `cargo` and `native`
  features enable `std`.
- Features only add code. `default = []`. A function that needs a missing feature returns an
  error (for example `ProtocolNotEnabled`).
