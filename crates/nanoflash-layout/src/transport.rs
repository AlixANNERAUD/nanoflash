//! The transports a backend talks through, and the errors they can report.
//!
//! A [`SerialPort`] is one open port; a [`PortProvider`] finds or reopens a port for resets that
//! make the device appear again as a new one. A [`UsbDevice`] is one open USB device that carries
//! control transfers; a [`UsbProvider`] finds or reopens such a device.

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
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
#[non_exhaustive]
pub enum TransportError {
    /// The operating system or the browser reported an error.
    Io {
        /// What it reported.
        message: String,
    },
    /// The device went away.
    Disconnected,
    /// No device matches the filter.
    NotFound {
        /// The filter, as `303a:1001`.
        filter: String,
    },
    /// The browser has no permission for a device matching the filter.
    NotGranted {
        /// The filter, as `303a:1001`.
        filter: String,
    },
    /// The device answered a USB request with a stall.
    Stall,
    /// A replayed transcript diverged from what the host did.
    Replay {
        /// The transcript line that diverged.
        line: usize,
        /// How it diverged.
        message: String,
    },
}

impl fmt::Display for TransportError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransportError::Io { message } => write!(formatter, "transport error: {message}"),
            TransportError::Disconnected => formatter.write_str("the device disconnected"),
            TransportError::NotFound { filter } => {
                write!(formatter, "no device matching {filter} was found")
            }
            TransportError::NotGranted { filter } => write!(
                formatter,
                "the browser has no permission for a device matching {filter}; select it once"
            ),
            TransportError::Stall => formatter.write_str("the device stalled"),
            TransportError::Replay { line, message } => {
                write!(formatter, "transcript line {line}: {message}")
            }
        }
    }
}

impl core::error::Error for TransportError {}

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

/// The class and the subclass of one interface of a USB device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsbInterface {
    /// `bInterfaceClass`.
    pub class: u8,
    /// `bInterfaceSubClass`.
    pub subclass: u8,
}

/// Selects the devices that have an interface of this class, and of this subclass when it is set.
///
/// DFU uses the class `0xfe` and the subclass `0x01`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InterfaceFilter {
    /// `bInterfaceClass`.
    pub class: u8,
    /// `bInterfaceSubClass`; any subclass when `None`.
    pub subclass: Option<u8>,
}

/// Selects the USB devices that a [`UsbProvider`] may open: a [`DeviceFilter`] and, optionally,
/// an interface that the device must have.
///
/// A vendor holds devices of several kinds: an ST-Link and the DFU mode of an STM32 chip share the
/// vendor `0x0483`. The interface tells them apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbFilter {
    /// The vendor, the product and the serial number.
    pub device: DeviceFilter,
    /// An interface that the device must have; any device when `None`.
    pub interface: Option<InterfaceFilter>,
}

impl From<DeviceFilter> for UsbFilter {
    fn from(device: DeviceFilter) -> UsbFilter {
        UsbFilter {
            device,
            interface: None,
        }
    }
}

impl UsbFilter {
    /// Whether a device with this identity and these interfaces is selected.
    pub fn matches(&self, identity: &UsbIdentity, interfaces: &[UsbInterface]) -> bool {
        self.device.matches(identity)
            && self.interface.is_none_or(|wanted| {
                interfaces.iter().any(|interface| {
                    interface.class == wanted.class
                        && wanted
                            .subclass
                            .is_none_or(|subclass| subclass == interface.subclass)
                })
            })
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
            if let Some(subclass) = interface.subclass {
                write!(formatter, " and subclass 0x{subclass:02x}")?;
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

/// One open USB device, which carries control transfers.
///
/// A backend reads the descriptors itself with standard `GET_DESCRIPTOR` requests, so that the
/// same code runs natively and in the browser. Bulk and interrupt transfers are not part of the
/// trait: the first backend that needs them adds them.
// Futures are not Send: browser APIs are single-threaded
// (docs/src/explanation/design-decisions.md, Constraints).
#[allow(async_fn_in_trait)]
pub trait UsbDevice {
    /// Sends a request that reads from the device. Fills the start of `buffer`, and returns the
    /// number of bytes that the device sent. The length of `buffer` is the length of the request.
    /// A device that stalls gives [`TransportError::Stall`]. A transfer that does not end within
    /// `timeout` gives [`TransportError::Io`].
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

    /// Claims `interface` and selects its alternate setting `alternate`.
    async fn select_interface(
        &mut self,
        interface: u8,
        alternate: u8,
    ) -> Result<(), TransportError>;

    /// Resets the device on the bus. The device can appear again as a new device.
    async fn reset(&mut self) -> Result<(), TransportError>;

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
        let filter = UsbFilter {
            device: DeviceFilter {
                vendor: 0x303a,
                product: None,
                serial_number: None,
            },
            interface: Some(InterfaceFilter {
                class: 0xfe,
                subclass: Some(0x01),
            }),
        };
        let hid = [UsbInterface {
            class: 3,
            subclass: 0,
        }];
        let dfu_interfaces = [
            hid[0],
            UsbInterface {
                class: 0xfe,
                subclass: 1,
            },
        ];
        assert!(!filter.matches(&programmer, &hid));
        assert!(!filter.matches(&dfu, &[]));
        assert!(filter.matches(&dfu, &dfu_interfaces));
        // The subclass counts when the filter has one.
        let other_subclass = [UsbInterface {
            class: 0xfe,
            subclass: 2,
        }];
        assert!(!filter.matches(&dfu, &other_subclass));
        let any_subclass = UsbFilter {
            interface: Some(InterfaceFilter {
                class: 0xfe,
                subclass: None,
            }),
            ..filter.clone()
        };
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
