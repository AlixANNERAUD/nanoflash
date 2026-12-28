//! The transports a backend talks through, and the errors they can report.
//!
//! A [`SerialPort`] is one open port; a [`PortProvider`] finds or reopens a port for resets that
//! make the device appear again as a new one. A [`UsbDevice`] is one open USB device that carries
//! control transfers and bulk transfers; a [`UsbProvider`] finds or reopens such a device.

use alloc::string::String;
use core::fmt;

use serde::{Deserialize, Serialize};

pub use core::time::Duration;

/// The state of the modem control lines. `true` means asserted, as `serialport`'s
/// `write_data_terminal_ready(true)` and Web Serial's `dataTerminalReady: true`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Signals {
    /// Data terminal ready.
    pub dtr: bool,
    /// Request to send.
    pub rts: bool,
}

/// The parity bit of a serial port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Parity {
    /// No parity bit. Every port opens like this.
    #[default]
    None,
    /// Even parity. The serial bootloader in the ROM of an STM32 uses it.
    Even,
}

/// The USB identity of a serial device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbIdentity {
    /// The USB vendor identifier.
    pub vendor: u16,
    /// The USB product identifier.
    pub product: u16,
    /// The serial number, when the device has one.
    pub serial_number: Option<String>,
}

/// Selects the devices a provider may open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawDeviceFilter", rename_all = "kebab-case")]
pub struct DeviceFilter {
    /// The USB vendor identifier.
    pub vendor: u16,
    /// The USB product identifier; any product when `None`.
    pub product: Option<u16>,
    /// The USB serial number; any device when `None`. Reopening a device that left sets it, so
    /// that another board of the same model is not picked instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
}

/// A filter as written in a manifest: integers or text for the identifiers.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct RawDeviceFilter {
    #[serde(deserialize_with = "crate::quantity::deserialize")]
    vendor: u64,
    #[serde(default, deserialize_with = "crate::quantity::deserialize_optional")]
    product: Option<u64>,
    #[serde(default)]
    serial_number: Option<String>,
}

impl TryFrom<RawDeviceFilter> for DeviceFilter {
    type Error = String;

    fn try_from(raw: RawDeviceFilter) -> Result<Self, String> {
        let vendor = u16::try_from(raw.vendor).map_err(|_| {
            alloc::format!(
                "the USB vendor identifier 0x{:x} does not fit in 16 bits (at most 0xffff)",
                raw.vendor
            )
        })?;
        let product = match raw.product {
            None => None,
            Some(product) => Some(u16::try_from(product).map_err(|_| {
                alloc::format!(
                    "the USB product identifier 0x{product:x} does not fit in 16 bits (at most 0xffff)"
                )
            })?),
        };
        Ok(DeviceFilter {
            vendor,
            product,
            serial_number: raw.serial_number,
        })
    }
}

impl DeviceFilter {
    /// Whether `identity` is selected by this filter. The serial number is only compared when
    /// the filter has one.
    pub fn matches(&self, identity: &UsbIdentity) -> bool {
        self.vendor == identity.vendor
            && self
                .product
                .is_none_or(|product| product == identity.product)
            && self
                .serial_number
                .as_ref()
                .is_none_or(|serial| identity.serial_number.as_ref() == Some(serial))
    }

    /// The filter selecting exactly the device of `identity`: its vendor, its product and, when
    /// it has one, its serial number.
    pub fn exact(identity: &UsbIdentity) -> DeviceFilter {
        DeviceFilter {
            vendor: identity.vendor,
            product: Some(identity.product),
            serial_number: identity.serial_number.clone(),
        }
    }
}

impl fmt::Display for DeviceFilter {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.product {
            Some(product) => write!(formatter, "{:04x}:{:04x}", self.vendor, product)?,
            None => write!(formatter, "{:04x}:*", self.vendor)?,
        }
        match &self.serial_number {
            Some(serial) => write!(formatter, " with the serial number {serial}"),
            None => Ok(()),
        }
    }
}

/// What can go wrong when talking to a serial port or to a USB device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "kebab-case")]
#[non_exhaustive]
pub enum TransportError {
    /// The operating system or the browser reported an error.
    #[error("transport error: {message}")]
    Io {
        /// What it reported.
        message: String,
    },
    /// The device went away.
    #[error("the device disconnected")]
    Disconnected,
    /// No device matches the filter.
    #[error("no device matching {filter} was found")]
    NotFound {
        /// The filter, as `303a:1001`.
        filter: String,
    },
    /// The browser has no permission for a device matching the filter.
    #[error("the browser has no permission for a device matching {filter}; select it once")]
    NotGranted {
        /// The filter, as `303a:1001`.
        filter: String,
    },
    /// The device answered a USB request with a stall.
    #[error("the device stalled")]
    Stall,
    /// The host or the browser cannot do what the call asks, and the same call fails again. This
    /// is not an error of the device: a caller must not take it for a request that the device
    /// dropped.
    #[error("not supported: {message}")]
    Unsupported {
        /// What cannot be done.
        message: String,
    },
    /// A replayed transcript diverged from what the host did.
    #[error("transcript line {line}: {message}")]
    Replay {
        /// The transcript line that diverged.
        line: usize,
        /// How it diverged.
        message: String,
    },
}

/// One open serial port.
// Futures are not Send: browser APIs are single-threaded
// (docs/src/explanation/design-decisions.md, Constraints).
#[allow(async_fn_in_trait)]
pub trait SerialPort {
    /// Waits up to `timeout` for data; returns 0 when nothing arrived.
    async fn read(&mut self, buffer: &mut [u8], timeout: Duration)
    -> Result<usize, TransportError>;

    /// Writes all of `data`.
    async fn write(&mut self, data: &[u8]) -> Result<(), TransportError>;

    /// Changes the baud rate.
    async fn set_baud_rate(&mut self, baud_rate: u32) -> Result<(), TransportError>;

    /// Changes the parity bit. A port that this method does not change has no parity bit.
    ///
    /// The default implementation accepts [`Parity::None`] only, so that an older transport still
    /// compiles.
    async fn set_parity(&mut self, parity: Parity) -> Result<(), TransportError> {
        match parity {
            Parity::None => Ok(()),
            _ => Err(TransportError::Unsupported {
                message: "this serial port cannot change its parity bit".into(),
            }),
        }
    }

    /// Sets the DTR and RTS lines.
    async fn set_signals(&mut self, signals: Signals) -> Result<(), TransportError>;

    /// Waits for `duration`.
    async fn sleep(&mut self, duration: Duration);

    /// The USB identity of the device, when it is a USB device.
    fn identity(&self) -> Option<UsbIdentity>;
}

/// Finds or reopens a port, for resets that re-enumerate (1200-baud touch, USB-Serial-JTAG).
// Futures are not Send: browser APIs are single-threaded
// (docs/src/explanation/design-decisions.md, Constraints).
#[allow(async_fn_in_trait)]
pub trait PortProvider {
    /// The kind of port this provider opens.
    type Port: SerialPort;

    /// Opens a device matching `filter`, waiting up to `timeout` for it to appear.
    async fn open(
        &mut self,
        filter: &DeviceFilter,
        baud_rate: u32,
        timeout: Duration,
    ) -> Result<Self::Port, TransportError>;

    /// How long to wait for the device of Caterina (AVR109), which goes back to the sketch 8 s
    /// after it started. A host may need more than 5 s to bind a new port (a driver on Windows,
    /// ModemManager on Linux), so the default is 7 s; the browser provider shortens it so that
    /// the permission button appears while Caterina still runs.
    fn caterina_reopen_timeout(&self) -> Duration {
        Duration::from_secs(7)
    }
}

/// A source of time, for code that must bound a wait by the time that passed.
///
/// [`SerialPort::read`] bounds one read, but a read that returns text at once does not tell how
/// long a loop of reads has lasted. A caller that needs an overall time limit gives a clock. The
/// host, the browser and the tests each have one: `nanoflash::native::SystemClock`,
/// `nanoflash::web::BrowserClock` and `nanoflash::testing::VirtualClock`.
pub trait Clock {
    /// The time since an origin that does not change. It never goes back.
    fn now(&self) -> Duration;
}

/// The kind of a USB control request: bits 5 and 6 of `bmRequestType`.
///
/// The three kinds are the ones that the USB specification defines. A host cannot send the fourth
/// value, which is reserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestKind {
    /// A request that every device has, such as `GET_DESCRIPTOR`.
    Standard,
    /// A request that the class of the interface defines, such as the requests of DFU.
    Class,
    /// A request that the maker of the device defines.
    Vendor,
}

/// The recipient of a USB control request: bits 0 to 4 of `bmRequestType`.
///
/// The values from 4 to 31 are reserved, so a host cannot send them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recipient {
    /// The whole device.
    Device,
    /// One interface. `index` of the request is its number.
    Interface,
    /// One endpoint. `index` of the request is its address.
    Endpoint,
    /// Another recipient.
    Other,
}

/// The setup stage of a USB control transfer, without the direction and the length.
///
/// The direction is the function that sends the request (`control_in` or `control_out`). The
/// length is the length of the buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlRequest {
    /// The kind of the request.
    pub kind: RequestKind,
    /// The recipient of the request.
    pub recipient: Recipient,
    /// `bRequest`.
    pub request: u8,
    /// `wValue`.
    pub value: u16,
    /// `wIndex`.
    pub index: u16,
}

impl ControlRequest {
    /// The byte `bmRequestType` of the setup packet. `device_to_host` is the direction bit.
    pub fn request_type(&self, device_to_host: bool) -> u8 {
        let direction = if device_to_host { 0x80 } else { 0x00 };
        let kind = match self.kind {
            RequestKind::Standard => 0x00,
            RequestKind::Class => 0x20,
            RequestKind::Vendor => 0x40,
        };
        let recipient = match self.recipient {
            Recipient::Device => 0,
            Recipient::Interface => 1,
            Recipient::Endpoint => 2,
            Recipient::Other => 3,
        };
        direction | kind | recipient
    }
}

/// The class, the subclass and the protocol of one interface of a USB device.
///
/// The interfaces of a device are those of its active configuration, with the first alternate
/// setting of each. Every transport gives them with this meaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct UsbInterface {
    /// `bInterfaceClass`.
    pub class: u8,
    /// `bInterfaceSubClass`.
    pub subclass: u8,
    /// `bInterfaceProtocol`.
    pub protocol: u8,
}

impl UsbInterface {
    /// An interface with this class, subclass and protocol.
    pub fn new(class: u8, subclass: u8, protocol: u8) -> UsbInterface {
        UsbInterface {
            class,
            subclass,
            protocol,
        }
    }
}

/// Selects the devices that have an interface of this class, and of this subclass and this
/// protocol when they are set.
///
/// DFU uses the class `0xfe` and the subclass `0x01`. The protocol tells the runtime interface of
/// an application (`0x01`) from the interface of the DFU mode (`0x02`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct InterfaceFilter {
    /// `bInterfaceClass`.
    pub class: u8,
    /// `bInterfaceSubClass`; any subclass when `None`.
    pub subclass: Option<u8>,
    /// `bInterfaceProtocol`; any protocol when `None`.
    pub protocol: Option<u8>,
}

impl InterfaceFilter {
    /// Selects the interfaces of this class, of any subclass and any protocol.
    pub fn new(class: u8) -> InterfaceFilter {
        InterfaceFilter {
            class,
            subclass: None,
            protocol: None,
        }
    }

    /// Selects only this subclass.
    #[must_use]
    pub fn with_subclass(mut self, subclass: u8) -> InterfaceFilter {
        self.subclass = Some(subclass);
        self
    }

    /// Selects only this protocol.
    #[must_use]
    pub fn with_protocol(mut self, protocol: u8) -> InterfaceFilter {
        self.protocol = Some(protocol);
        self
    }

    /// Whether `interface` is selected.
    pub fn matches(&self, interface: &UsbInterface) -> bool {
        interface.class == self.class
            && self
                .subclass
                .is_none_or(|subclass| subclass == interface.subclass)
            && self
                .protocol
                .is_none_or(|protocol| protocol == interface.protocol)
    }
}

/// Selects the USB devices that a [`UsbProvider`] may open: a [`DeviceFilter`] and, optionally,
/// an interface that the device must have.
///
/// A vendor holds devices of several kinds: an ST-Link and the DFU mode of an STM32 chip share the
/// vendor `0x0483`. The interface tells them apart.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct UsbFilter {
    /// The vendor, the product and the serial number.
    pub device: DeviceFilter,
    /// An interface that the device must have; any device when `None`.
    pub interface: Option<InterfaceFilter>,
}

impl UsbFilter {
    /// Selects the devices of `device`, whatever their interfaces.
    pub fn new(device: DeviceFilter) -> UsbFilter {
        UsbFilter {
            device,
            interface: None,
        }
    }

    /// Selects only the devices that have an interface that `interface` selects.
    #[must_use]
    pub fn with_interface(mut self, interface: InterfaceFilter) -> UsbFilter {
        self.interface = Some(interface);
        self
    }

    /// Whether a device with this identity and these interfaces is selected. `interfaces` are
    /// those of the active configuration of the device, as [`UsbInterface`] tells.
    pub fn matches(&self, identity: &UsbIdentity, interfaces: &[UsbInterface]) -> bool {
        self.device.matches(identity)
            && self
                .interface
                .is_none_or(|wanted| interfaces.iter().any(|interface| wanted.matches(interface)))
    }
}

impl From<DeviceFilter> for UsbFilter {
    fn from(device: DeviceFilter) -> UsbFilter {
        UsbFilter::new(device)
    }
}

impl fmt::Display for UsbFilter {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.device)?;
        if let Some(interface) = self.interface {
            write!(
                formatter,
                " with an interface of class 0x{:02x}",
                interface.class
            )?;
            match (interface.subclass, interface.protocol) {
                (Some(subclass), Some(protocol)) => write!(
                    formatter,
                    ", subclass 0x{subclass:02x} and protocol 0x{protocol:02x}"
                )?,
                (Some(subclass), None) => write!(formatter, " and subclass 0x{subclass:02x}")?,
                (None, Some(protocol)) => write!(formatter, " and protocol 0x{protocol:02x}")?,
                (None, None) => {}
            }
        }
        Ok(())
    }
}

/// The largest length of a USB control transfer: `wLength` of the setup packet has 16 bits.
pub const MAXIMUM_CONTROL_LENGTH: usize = 65535;

/// Checks the length of a control transfer, so that every transport refuses a long one with the
/// same error, before it reaches a device.
pub fn check_control_length(length: usize) -> Result<u16, TransportError> {
    u16::try_from(length).map_err(|_| TransportError::Io {
        message: alloc::format!(
            "a control transfer holds at most {MAXIMUM_CONTROL_LENGTH} bytes, not {length}"
        ),
    })
}

/// The largest length of one bulk transfer that a backend sends or asks for. A backend splits a
/// longer transfer. The limit bounds the buffers that a transport allocates for one transfer.
pub const MAXIMUM_BULK_LENGTH: usize = 65536;

/// Checks the length of a bulk transfer, so that every transport refuses a long one with the same
/// error, before it reaches a device.
pub fn check_bulk_length(length: usize) -> Result<(), TransportError> {
    if length > MAXIMUM_BULK_LENGTH {
        return Err(TransportError::Io {
            message: alloc::format!(
                "a bulk transfer holds at most {MAXIMUM_BULK_LENGTH} bytes, not {length}"
            ),
        });
    }
    Ok(())
}

/// Whether `select_interface` has to send `SET_INTERFACE` for the setting `alternate` of a claimed
/// interface that has `settings` alternate settings. An interface with one setting is in it
/// already, and its device may stall the request (USB 2.0, section 9.4.10): the boot ROM of the
/// RP2350 does. A count of 0 means that the transport does not know the settings.
#[doc(hidden)]
pub fn needs_set_interface(alternate: u8, settings: usize) -> bool {
    alternate != 0 || settings != 1
}

/// The error of a transport that has no bulk transfers.
fn no_bulk_transfers() -> TransportError {
    TransportError::Io {
        message: "this USB transport has no bulk transfers".into(),
    }
}

/// One open USB device, which carries control transfers and bulk transfers.
///
/// A backend reads the descriptors itself with standard `GET_DESCRIPTOR` requests, so that the
/// same code runs natively and in the browser. It also finds the addresses of the bulk endpoints
/// in the configuration descriptor. Interrupt and isochronous transfers are not part of the
/// trait.
///
/// The bulk transfers have default implementations that fail, so that a transport written before
/// them still compiles. A bulk transfer goes to an endpoint of an interface that
/// [`UsbDevice::select_interface`] claimed first.
// Futures are not Send: browser APIs are single-threaded
// (docs/src/explanation/design-decisions.md, Constraints).
#[allow(async_fn_in_trait)]
pub trait UsbDevice {
    /// Sends a request that reads from the device. Fills the start of `buffer`, and returns the
    /// number of bytes that the device sent. The length of `buffer` is the length of the request.
    /// A device that stalls gives [`TransportError::Stall`]. A transfer that does not end within
    /// `timeout` gives [`TransportError::Io`]. A transport that cannot send the request at all
    /// gives [`TransportError::Unsupported`], not `Io`: a caller may take `Io` for a request that
    /// the device dropped.
    async fn control_in(
        &mut self,
        request: ControlRequest,
        buffer: &mut [u8],
        timeout: Duration,
    ) -> Result<usize, TransportError>;

    /// Sends a request with all of `data`. Errors are those of [`UsbDevice::control_in`].
    async fn control_out(
        &mut self,
        request: ControlRequest,
        data: &[u8],
        timeout: Duration,
    ) -> Result<(), TransportError>;

    /// Claims `interface` and selects its alternate setting `alternate`. A transport sends no
    /// `SET_INTERFACE` for the setting 0 of an interface that has no other setting, because the
    /// device may stall it.
    async fn select_interface(
        &mut self,
        interface: u8,
        alternate: u8,
    ) -> Result<(), TransportError>;

    /// Resets the device on the bus. The device can appear again as a new device.
    async fn reset(&mut self) -> Result<(), TransportError>;

    /// Sends all of `data` to the bulk OUT endpoint with the address `endpoint` (bit 7 clear).
    /// Empty `data` sends a zero-length packet. A device that stalls gives
    /// [`TransportError::Stall`]. A transfer that does not end within `timeout`, or a device that
    /// takes fewer bytes, gives [`TransportError::Io`]. `data` holds at most
    /// [`MAXIMUM_BULK_LENGTH`] bytes.
    async fn bulk_out(
        &mut self,
        endpoint: u8,
        data: &[u8],
        timeout: Duration,
    ) -> Result<(), TransportError> {
        let _ = (endpoint, data, timeout);
        Err(no_bulk_transfers())
    }

    /// Reads from the bulk IN endpoint with the address `endpoint` (bit 7 set) until the device
    /// ends the transfer with a short packet or `buffer` is full. Fills the start of `buffer` and
    /// returns the number of bytes that the device sent: 0 for a zero-length packet. A device that
    /// sends more than `buffer` holds gives [`TransportError::Io`]. The other errors are those of
    /// [`UsbDevice::bulk_out`].
    async fn bulk_in(
        &mut self,
        endpoint: u8,
        buffer: &mut [u8],
        timeout: Duration,
    ) -> Result<usize, TransportError> {
        let _ = (endpoint, buffer, timeout);
        Err(no_bulk_transfers())
    }

    /// Clears the halt (stall) of the bulk endpoint with the address `endpoint`, on the device and
    /// on the host, with the standard request `CLEAR_FEATURE(ENDPOINT_HALT)`.
    async fn clear_halt(&mut self, endpoint: u8) -> Result<(), TransportError> {
        let _ = endpoint;
        Err(no_bulk_transfers())
    }

    /// Whether a bulk transfer that passed its timeout is still pending in the host. It takes the
    /// next data of its endpoint, so a new transfer on that endpoint cannot work: do not try
    /// again. A transport that cancels a transfer at its timeout keeps the default, `false`.
    fn has_pending_transfer(&self) -> bool {
        false
    }

    /// Waits for `duration`.
    async fn sleep(&mut self, duration: Duration);

    /// The vendor, the product and the serial number of the device.
    fn identity(&self) -> UsbIdentity;
}

/// Finds or opens again a USB device, for resets and detach requests after which the device
/// appears again as a new one.
// Futures are not Send: browser APIs are single-threaded
// (docs/src/explanation/design-decisions.md, Constraints).
#[allow(async_fn_in_trait)]
pub trait UsbProvider {
    /// The kind of device this provider opens.
    type Device: UsbDevice;

    /// Opens a device matching `filter`, waiting up to `timeout` for it to appear. A device
    /// that has the vendor and the product but not the interface of the filter is skipped.
    ///
    /// The interfaces of a device are those of its active configuration, with the first alternate
    /// setting of each. The native transport reads them from the operating system as `nusb` 0.2
    /// gives them: the sysfs tree on Linux (the current alternate setting), the configuration
    /// descriptor on Windows (the first alternate setting) and the interface children of the
    /// device in IOKit on macOS. A transport for the browser must give the same meaning.
    async fn open(
        &mut self,
        filter: &UsbFilter,
        timeout: Duration,
    ) -> Result<Self::Device, TransportError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    fn identity(serial_number: Option<&str>) -> UsbIdentity {
        UsbIdentity {
            vendor: 0x303a,
            product: 0x1001,
            serial_number: serial_number.map(String::from),
        }
    }

    /// A transport from before the parity: it has the required methods only.
    struct Older;

    impl SerialPort for Older {
        async fn read(&mut self, _: &mut [u8], _: Duration) -> Result<usize, TransportError> {
            Ok(0)
        }
        async fn write(&mut self, _: &[u8]) -> Result<(), TransportError> {
            Ok(())
        }
        async fn set_baud_rate(&mut self, _: u32) -> Result<(), TransportError> {
            Ok(())
        }
        async fn set_signals(&mut self, _: Signals) -> Result<(), TransportError> {
            Ok(())
        }
        async fn sleep(&mut self, _: Duration) {}
        fn identity(&self) -> Option<UsbIdentity> {
            None
        }
    }

    #[test]
    fn an_older_transport_has_no_parity_bit() {
        pollster::block_on(async {
            assert_eq!(Older.set_parity(Parity::None).await, Ok(()));
            assert!(matches!(
                Older.set_parity(Parity::Even).await,
                Err(TransportError::Unsupported { .. })
            ));
        });
    }

    #[test]
    fn exact_filters_compare_the_serial_number() {
        let first = identity(Some("FIRST"));
        let second = identity(Some("SECOND"));
        let filter = DeviceFilter::exact(&second);
        assert!(filter.matches(&second));
        assert!(!filter.matches(&first));
        assert!(!filter.matches(&identity(None)));
        assert_eq!(
            filter.to_string(),
            "303a:1001 with the serial number SECOND"
        );
        // Without a serial number, any device of the model matches.
        let any = DeviceFilter::exact(&identity(None));
        assert!(any.matches(&first) && any.matches(&second));
        assert_eq!(any.to_string(), "303a:1001");
    }

    #[test]
    fn request_type_has_the_direction_the_kind_and_the_recipient() {
        let request = |kind, recipient| ControlRequest {
            kind,
            recipient,
            request: 0,
            value: 0,
            index: 0,
        };
        // DFU_GETSTATUS and DFU_DNLOAD: class requests to an interface.
        let dfu = request(RequestKind::Class, Recipient::Interface);
        assert_eq!(dfu.request_type(true), 0xa1);
        assert_eq!(dfu.request_type(false), 0x21);
        // GET_DESCRIPTOR: a standard request to the device.
        let descriptor = request(RequestKind::Standard, Recipient::Device);
        assert_eq!(descriptor.request_type(true), 0x80);
        assert_eq!(descriptor.request_type(false), 0x00);
        let vendor = request(RequestKind::Vendor, Recipient::Endpoint);
        assert_eq!(vendor.request_type(true), 0xc2);
        assert_eq!(
            request(RequestKind::Vendor, Recipient::Other).request_type(false),
            0x43
        );
    }

    #[test]
    fn a_stall_has_its_own_message() {
        assert_eq!(TransportError::Stall.to_string(), "the device stalled");
        assert_eq!(
            TransportError::Io {
                message: "x".into()
            }
            .to_string(),
            "transport error: x"
        );
    }

    #[test]
    fn an_interface_tells_devices_of_one_vendor_apart() {
        let programmer = identity(None);
        let dfu = UsbIdentity {
            product: 0xdf11,
            ..identity(None)
        };
        let vendor = DeviceFilter {
            vendor: 0x303a,
            product: None,
            serial_number: None,
        };
        let filter = UsbFilter::new(vendor.clone())
            .with_interface(InterfaceFilter::new(0xfe).with_subclass(0x01));
        let hid = [UsbInterface::new(3, 0, 0)];
        let dfu_interfaces = [hid[0], UsbInterface::new(0xfe, 1, 2)];
        assert!(!filter.matches(&programmer, &hid));
        assert!(!filter.matches(&dfu, &[]));
        assert!(filter.matches(&dfu, &dfu_interfaces));
        // The subclass counts when the filter has one.
        let other_subclass = [UsbInterface::new(0xfe, 2, 0)];
        assert!(!filter.matches(&dfu, &other_subclass));
        let any_subclass = UsbFilter::new(vendor).with_interface(InterfaceFilter::new(0xfe));
        assert!(any_subclass.matches(&dfu, &other_subclass));
        // The device filter still applies, and no interface in the filter means any interface.
        assert!(!any_subclass.matches(
            &UsbIdentity {
                vendor: 1,
                ..dfu.clone()
            },
            &other_subclass
        ));
        let plain = UsbFilter::from(any_subclass.device.clone());
        assert!(plain.matches(&programmer, &[]));
        assert_eq!(plain.to_string(), "303a:*");
        assert_eq!(
            any_subclass.to_string(),
            "303a:* with an interface of class 0xfe"
        );
        assert_eq!(
            filter.to_string(),
            "303a:* with an interface of class 0xfe and subclass 0x01"
        );
    }

    #[test]
    fn the_protocol_tells_the_runtime_interface_from_the_dfu_mode() {
        let device = identity(None);
        let runtime = [UsbInterface::new(0xfe, 1, 1)];
        let dfu_mode = [UsbInterface::new(0xfe, 1, 2)];
        let filter = UsbFilter::new(DeviceFilter::exact(&device)).with_interface(
            InterfaceFilter::new(0xfe)
                .with_subclass(0x01)
                .with_protocol(0x02),
        );
        assert!(!filter.matches(&device, &runtime));
        assert!(filter.matches(&device, &dfu_mode));
        // Without a protocol, both match.
        let any_protocol = UsbFilter::new(DeviceFilter::exact(&device))
            .with_interface(InterfaceFilter::new(0xfe).with_subclass(0x01));
        assert!(any_protocol.matches(&device, &runtime));
        assert!(any_protocol.matches(&device, &dfu_mode));
        assert_eq!(
            filter.to_string(),
            "303a:1001 with an interface of class 0xfe, subclass 0x01 and protocol 0x02"
        );
        let protocol_only = UsbFilter::new(DeviceFilter::exact(&device))
            .with_interface(InterfaceFilter::new(0xfe).with_protocol(2));
        assert_eq!(
            protocol_only.to_string(),
            "303a:1001 with an interface of class 0xfe and protocol 0x02"
        );
    }

    #[test]
    fn a_bulk_transfer_holds_at_most_65536_bytes() {
        assert_eq!(check_bulk_length(0), Ok(()));
        assert_eq!(check_bulk_length(65536), Ok(()));
        match check_bulk_length(65537) {
            Err(TransportError::Io { message }) => {
                assert_eq!(
                    message,
                    "a bulk transfer holds at most 65536 bytes, not 65537"
                );
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_only_setting_of_an_interface_needs_no_request() {
        assert!(!needs_set_interface(0, 1));
        assert!(needs_set_interface(0, 2));
        assert!(needs_set_interface(1, 2));
        // The device answers for a setting that its descriptors do not have.
        assert!(needs_set_interface(1, 1));
        assert!(needs_set_interface(0, 0));
    }

    #[test]
    fn a_transport_without_bulk_transfers_refuses_them() {
        struct ControlOnly;
        impl UsbDevice for ControlOnly {
            async fn control_in(
                &mut self,
                _: ControlRequest,
                _: &mut [u8],
                _: Duration,
            ) -> Result<usize, TransportError> {
                Ok(0)
            }
            async fn control_out(
                &mut self,
                _: ControlRequest,
                _: &[u8],
                _: Duration,
            ) -> Result<(), TransportError> {
                Ok(())
            }
            async fn select_interface(&mut self, _: u8, _: u8) -> Result<(), TransportError> {
                Ok(())
            }
            async fn reset(&mut self) -> Result<(), TransportError> {
                Ok(())
            }
            async fn sleep(&mut self, _: Duration) {}
            fn identity(&self) -> UsbIdentity {
                identity(None)
            }
        }
        let mut device = ControlOnly;
        let timeout = Duration::from_millis(1);
        let refused = |result: Result<(), TransportError>| match result {
            Err(TransportError::Io { message }) => {
                assert!(message.contains("no bulk"), "{message}")
            }
            other => panic!("{other:?}"),
        };
        refused(pollster::block_on(device.bulk_out(1, &[0], timeout)));
        refused(pollster::block_on(device.bulk_in(0x81, &mut [0; 4], timeout)).map(drop));
        refused(pollster::block_on(device.clear_halt(0x81)));
    }

    #[test]
    fn a_control_transfer_holds_at_most_65535_bytes() {
        assert_eq!(check_control_length(0), Ok(0));
        assert_eq!(check_control_length(65535), Ok(65535));
        match check_control_length(70000) {
            Err(TransportError::Io { message }) => {
                assert_eq!(
                    message,
                    "a control transfer holds at most 65535 bytes, not 70000"
                );
            }
            other => panic!("{other:?}"),
        }
    }
}
