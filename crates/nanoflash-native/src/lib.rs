//! The serial transport of the host, over the `serialport` crate.
//!
//! These calls block: reading waits for the port timeout and sleeping parks the thread. That is
//! harmless on the command line's single-threaded executor. A library user in a multi-threaded
//! runtime runs the flashing on a dedicated thread.

#![forbid(unsafe_code)]

mod open_error;
use open_error::open_error;
#[cfg(feature = "uf2")]
mod volume;
#[cfg(feature = "uf2")]
pub use volume::{NativeVolume, NativeVolumeProvider};

use std::boxed::Box;
use std::io::{ErrorKind, Read, Write};
use std::string::{String, ToString};
use std::time::Instant;
use std::vec::Vec;

use serde::Serialize;
use serialport::{SerialPortType, UsbPortInfo};

use nanoflash_layout::transport::{
    Clock, DeviceFilter, Duration, Parity, PortProvider, SerialPort, Signals, TransportError,
    UsbIdentity,
};

/// How often the provider looks for a device that has not appeared yet.
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// How long one write may wait for the device to accept data.
const WRITE_TIMEOUT: Duration = Duration::from_secs(1);

/// How many writes in a row may make no progress before the port is given up on.
const WRITE_STALLS: u32 = 5;

/// The monotonic clock of the host. Its origin is the moment that [`SystemClock::new`] ran.
#[derive(Debug, Clone, Copy)]
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    /// A clock whose origin is now.
    pub fn new() -> Self {
        SystemClock {
            origin: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.origin.elapsed()
    }
}

/// A serial port of the host.
pub struct NativeSerialPort {
    port: Box<dyn serialport::SerialPort>,
    path: String,
    identity: Option<UsbIdentity>,
    timeout: Duration,
}

/// A serial port found on the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PortInformation {
    /// The device path (`/dev/ttyACM0`, `COM3`).
    pub path: String,
    /// The USB identity, for USB ports.
    pub identity: Option<UsbIdentity>,
    /// The product name the device reports, when it does.
    pub product: Option<String>,
}

fn identity_of(information: &UsbPortInfo) -> UsbIdentity {
    UsbIdentity {
        vendor: information.vid,
        product: information.pid,
        serial_number: information.serial_number.clone(),
    }
}

fn is_disconnection(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::BrokenPipe | ErrorKind::NotConnected | ErrorKind::UnexpectedEof
    ) || matches!(error.raw_os_error(), Some(5 | 6 | 19))
}

fn io_error(path: &str, error: &std::io::Error) -> TransportError {
    if is_disconnection(error) {
        TransportError::Disconnected
    } else {
        TransportError::Io {
            message: std::format!("{path}: {error}"),
        }
    }
}

fn serial_error(path: &str, error: &serialport::Error) -> TransportError {
    match error.kind() {
        serialport::ErrorKind::NoDevice => TransportError::Disconnected,
        serialport::ErrorKind::Io(kind) if is_disconnection(&std::io::Error::from(kind)) => {
            TransportError::Disconnected
        }
        _ => TransportError::Io {
            message: std::format!("{path}: {error}"),
        },
    }
}

/// The serial ports of the host.
pub fn list_ports() -> Result<Vec<PortInformation>, TransportError> {
    let ports = serialport::available_ports().map_err(|error| TransportError::Io {
        message: std::format!("cannot list the serial ports: {error}"),
    })?;
    Ok(ports
        .into_iter()
        .map(|port| {
            let (identity, product) = match &port.port_type {
                SerialPortType::UsbPort(usb) => (Some(identity_of(usb)), usb.product.clone()),
                _ => (None, None),
            };
            PortInformation {
                path: port.port_name,
                identity,
                product,
            }
        })
        .collect())
}

impl NativeSerialPort {
    /// Opens the port at `path` with 8 data bits, no parity and one stop bit.
    pub fn open(path: &str, baud_rate: u32) -> Result<NativeSerialPort, TransportError> {
        NativeSerialPort::open_with_identity(path, baud_rate, identity_by_path(path))
    }

    fn open_with_identity(
        path: &str,
        baud_rate: u32,
        identity: Option<UsbIdentity>,
    ) -> Result<NativeSerialPort, TransportError> {
        let timeout = Duration::from_millis(100);
        let port = serialport::new(path, baud_rate)
            .timeout(timeout)
            .open()
            .map_err(|error| open_error(path, &error))?;
        Ok(NativeSerialPort {
            port,
            path: path.to_string(),
            identity,
            timeout,
        })
    }

    #[cfg(all(test, unix))]
    fn from_port(port: Box<dyn serialport::SerialPort>, path: &str) -> NativeSerialPort {
        NativeSerialPort {
            port,
            path: path.to_string(),
            identity: None,
            timeout: Duration::from_millis(100),
        }
    }

    fn set_timeout(&mut self, timeout: Duration) -> Result<(), TransportError> {
        if timeout != self.timeout {
            self.port
                .set_timeout(timeout)
                .map_err(|error| serial_error(&self.path, &error))?;
            self.timeout = timeout;
        }
        Ok(())
    }

    /// The path the port was opened with.
    pub fn path(&self) -> &str {
        &self.path
    }
}

/// Looks the identity up by path, after resolving links such as `/dev/serial/by-id/...`.
fn identity_by_path(path: &str) -> Option<UsbIdentity> {
    let ports = serialport::available_ports().ok()?;
    let wanted = std::fs::canonicalize(path).ok();
    ports.into_iter().find_map(|port| {
        let SerialPortType::UsbPort(usb) = &port.port_type else {
            return None;
        };
        // Names such as `COM3` cannot be canonicalized: compare them as written.
        let same = match (&wanted, std::fs::canonicalize(&port.port_name)) {
            (Some(wanted), Ok(candidate)) => *wanted == candidate,
            _ => port.port_name == path,
        };
        same.then(|| identity_of(usb))
    })
}

impl SerialPort for NativeSerialPort {
    async fn read(
        &mut self,
        buffer: &mut [u8],
        timeout: Duration,
    ) -> Result<usize, TransportError> {
        self.set_timeout(timeout)?;
        // An interrupted call is retried, bounded like a stalled write.
        let mut interruptions = 0;
        loop {
            match self.port.read(buffer) {
                Ok(count) => return Ok(count),
                Err(error) if error.kind() == ErrorKind::TimedOut => return Ok(0),
                Err(error) if error.kind() == ErrorKind::Interrupted => {
                    interruptions += 1;
                    if interruptions >= WRITE_STALLS {
                        return Err(io_error(&self.path, &error));
                    }
                }
                Err(error) => return Err(io_error(&self.path, &error)),
            }
        }
    }

    async fn write(&mut self, data: &[u8]) -> Result<(), TransportError> {
        // The timeout of the last read must not cut a large write short.
        self.set_timeout(WRITE_TIMEOUT)?;
        let mut rest = data;
        let mut stalls = 0;
        while !rest.is_empty() {
            match self.port.write(rest) {
                Ok(0) => {
                    return Err(TransportError::Io {
                        message: std::format!("{}: the port accepted no data", self.path),
                    });
                }
                Ok(count) => {
                    rest = rest.get(count..).unwrap_or_default();
                    stalls = 0;
                }
                Err(error)
                    if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::Interrupted) =>
                {
                    stalls += 1;
                    if stalls >= WRITE_STALLS {
                        return Err(io_error(&self.path, &error));
                    }
                }
                Err(error) => return Err(io_error(&self.path, &error)),
            }
        }
        self.port
            .flush()
            .map_err(|error| io_error(&self.path, &error))
    }

    async fn set_baud_rate(&mut self, baud_rate: u32) -> Result<(), TransportError> {
        self.port
            .set_baud_rate(baud_rate)
            .map_err(|error| serial_error(&self.path, &error))
    }

    async fn set_parity(&mut self, parity: Parity) -> Result<(), TransportError> {
        let parity = match parity {
            Parity::None => serialport::Parity::None,
            Parity::Even => serialport::Parity::Even,
            other => {
                return Err(TransportError::Unsupported {
                    message: std::format!("{}: the parity {other:?}", self.path),
                });
            }
        };
        self.port
            .set_parity(parity)
            .map_err(|error| serial_error(&self.path, &error))
    }

    async fn set_signals(&mut self, signals: Signals) -> Result<(), TransportError> {
        let identity = self.identity.as_ref();
        write_lines(signals, cfg!(windows), identity, |line, level| match line {
            Line::DataTerminalReady => self.port.write_data_terminal_ready(level),
            Line::RequestToSend => self.port.write_request_to_send(level),
        })
        .map_err(|error| serial_error(&self.path, &error))
    }

    async fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }

    fn identity(&self) -> Option<UsbIdentity> {
        self.identity.clone()
    }
}

/// One of the two control lines that nanoflash sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    DataTerminalReady,
    RequestToSend,
}

/// Whether `identity` is the USB-OTG device of an ESP32-S2, ESP32-S3 or ESP32-P4. Its product
/// identifier is the chip identifier, as `usb_otg_product` in `nanoflash-espressif` gives it. That
/// crate is above this one.
fn is_espressif_usb_otg(identity: Option<&UsbIdentity>) -> bool {
    identity
        .is_some_and(|identity| identity.vendor == 0x303A && matches!(identity.product, 2 | 9 | 18))
}

/// Sets the two lines of the port `identity` with `write`, one at a time.
///
/// The usual circuit of an Espressif board holds the chip in reset while RTS is set and DTR is
/// not. Linux and macOS set both lines when they open a port. To clear both, DTR first would
/// leave RTS set alone for a moment, which restarts the board: so RTS goes first then. Windows
/// only propagates DTR on a change of RTS, so DTR always goes first there.
///
/// The USB-OTG device of an Espressif chip has no such circuit. The ESP-IDF console on it
/// restarts the chip when RTS falls: into the boot loader when DTR is set, else into the
/// application. So DTR goes first for it too.
fn write_lines<E>(
    signals: Signals,
    windows: bool,
    identity: Option<&UsbIdentity>,
    mut write: impl FnMut(Line, bool) -> Result<(), E>,
) -> Result<(), E> {
    let both_clear = !signals.dtr && !signals.rts;
    if both_clear && !windows && !is_espressif_usb_otg(identity) {
        write(Line::RequestToSend, false)?;
        write(Line::DataTerminalReady, false)
    } else {
        write(Line::DataTerminalReady, signals.dtr)?;
        write(Line::RequestToSend, signals.rts)
    }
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

/// Opens the first of `ports` that `filter` selects and `open` accepts. The error of a port that
/// matches but does not open (no permission, for example) goes to `failure`. When no port is
/// selected, the device is gone: `failure` is cleared, so that the wait ends with `NotFound`, not
/// with the error of a port that is no longer there.
fn open_matching<T>(
    ports: &[PortInformation],
    filter: &DeviceFilter,
    failure: &mut Option<TransportError>,
    mut open: impl FnMut(&PortInformation) -> Result<T, TransportError>,
) -> Option<T> {
    let mut any_selected = false;
    for port in ports {
        let selected = port
            .identity
            .as_ref()
            .is_some_and(|identity| filter.matches(identity));
        if !selected {
            continue;
        }
        any_selected = true;
        match open(port) {
            Ok(opened) => return Some(opened),
            Err(error) => keep(failure, error),
        }
    }
    if !any_selected {
        *failure = None;
    }
    None
}

/// Finds ports of the host by their USB identity.
#[derive(Default)]
pub struct NativePortProvider;

impl PortProvider for NativePortProvider {
    type Port = NativeSerialPort;

    async fn open(
        &mut self,
        filter: &DeviceFilter,
        baud_rate: u32,
        timeout: Duration,
    ) -> Result<NativeSerialPort, TransportError> {
        // A timeout too large for the clock means no deadline.
        let deadline = Instant::now().checked_add(timeout);
        // The last error that is not a missing or a vanished device.
        let mut failure = None;
        loop {
            // Listing and opening errors are retried: the device may still be appearing.
            match list_ports() {
                Ok(ports) => {
                    let opened = open_matching(&ports, filter, &mut failure, |port| {
                        NativeSerialPort::open_with_identity(
                            &port.path,
                            baud_rate,
                            port.identity.clone(),
                        )
                    });
                    if let Some(opened) = opened {
                        return Ok(opened);
                    }
                }
                Err(error) => keep(&mut failure, error),
            }
            let pause = match deadline {
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return Err(failure.unwrap_or_else(|| TransportError::NotFound {
                            filter: filter.to_string(),
                        }));
                    }
                    POLL_INTERVAL.min(deadline - now)
                }
                None => POLL_INTERVAL,
            };
            std::thread::sleep(pause);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_clock_starts_near_zero_and_never_goes_back() {
        let clock = SystemClock::new();
        let first = clock.now();
        assert!(first < Duration::from_secs(5));
        assert!(clock.now() >= first);
    }

    /// What `write_lines` does to lines that are both set, as Linux leaves them when it opens a
    /// port.
    struct Written {
        lines: Vec<(Line, bool)>,
        /// RTS was set and DTR clear between two writes: the reset state of the usual circuit.
        reset: bool,
        /// RTS fell while DTR was set: the ESP-IDF console on USB-OTG starts the boot loader.
        boot_loader: bool,
    }

    fn write(dtr: bool, rts: bool, windows: bool, device: Option<(u16, u16)>) -> Written {
        let identity = device.map(
            |(vendor, product)| nanoflash_layout::transport::UsbIdentity {
                vendor,
                product,
                serial_number: None,
            },
        );
        let mut written = Written {
            lines: Vec::new(),
            reset: false,
            boot_loader: false,
        };
        let (mut present_dtr, mut present_rts) = (true, true);
        write_lines(
            Signals { dtr, rts },
            windows,
            identity.as_ref(),
            |line, level| {
                match line {
                    Line::DataTerminalReady => present_dtr = level,
                    Line::RequestToSend => {
                        written.boot_loader |= present_rts && !level && present_dtr;
                        present_rts = level;
                    }
                }
                written.reset |= present_rts && !present_dtr;
                written.lines.push((line, level));
                Ok::<(), ()>(())
            },
        )
        .unwrap();
        written
    }

    const BOTH_CLEARED_REQUEST_TO_SEND_FIRST: [(Line, bool); 2] = [
        (Line::RequestToSend, false),
        (Line::DataTerminalReady, false),
    ];

    #[test]
    fn clearing_both_lines_of_an_open_port_does_not_reset_the_board() {
        // An unknown port, a USB Serial/JTAG port and a UART bridge.
        for device in [None, Some((0x303A, 0x1001)), Some((0x10C4, 0xEA60))] {
            let written = write(false, false, false, device);
            assert_eq!(
                written.lines, BOTH_CLEARED_REQUEST_TO_SEND_FIRST,
                "{device:?}"
            );
            assert!(!written.reset, "{device:?}");
        }
    }

    #[test]
    fn clearing_both_lines_of_a_usb_otg_device_does_not_start_the_boot_loader() {
        for product in [2, 9, 18] {
            let written = write(false, false, false, Some((0x303A, product)));
            assert_eq!(
                written.lines,
                [
                    (Line::DataTerminalReady, false),
                    (Line::RequestToSend, false)
                ],
                "{product}"
            );
            assert!(!written.boot_loader, "{product}");
        }
    }

    #[test]
    fn windows_and_the_other_states_set_data_terminal_ready_first() {
        for (dtr, rts, windows) in [
            (false, false, true),
            (true, false, false),
            (false, true, false),
            (true, true, false),
        ] {
            assert_eq!(
                write(dtr, rts, windows, None).lines,
                [(Line::DataTerminalReady, dtr), (Line::RequestToSend, rts)],
                "{dtr} {rts} {windows}"
            );
        }
    }

    #[test]
    fn identity_of_a_usb_port() {
        let information = serialport::UsbPortInfo {
            vid: 0x303a,
            pid: 0x1001,
            serial_number: Some("ab".into()),
            manufacturer: None,
            product: None,
        };
        assert_eq!(
            identity_of(&information),
            nanoflash_layout::transport::UsbIdentity {
                vendor: 0x303a,
                product: 0x1001,
                serial_number: Some("ab".into())
            }
        );
    }

    fn usb_port(path: &str, vendor: u16, product: u16) -> PortInformation {
        PortInformation {
            path: path.to_string(),
            identity: Some(UsbIdentity {
                vendor,
                product,
                serial_number: None,
            }),
            product: None,
        }
    }

    #[test]
    fn a_port_that_does_not_open_keeps_its_error() {
        let filter = DeviceFilter {
            vendor: 0x2341,
            product: Some(0x805a),
            serial_number: None,
        };
        let ports = [
            usb_port("/dev/ttyUSB0", 0x10c4, 0xea60),
            usb_port("/dev/ttyACM0", 0x2341, 0x805a),
        ];
        let mut failure = None;
        let mut tried = Vec::new();
        let opened = open_matching(&ports, &filter, &mut failure, |port| {
            tried.push(port.path.clone());
            Err::<(), _>(TransportError::Io {
                message: "/dev/ttyACM0: Permission denied".to_string(),
            })
        });
        assert_eq!(opened, None);
        // A port that the filter does not select is not opened.
        assert_eq!(tried, ["/dev/ttyACM0"]);
        assert_eq!(
            failure,
            Some(TransportError::Io {
                message: "/dev/ttyACM0: Permission denied".to_string()
            })
        );
    }

    #[test]
    fn an_error_of_a_port_that_is_gone_is_forgotten() {
        let filter = DeviceFilter {
            vendor: 0x2341,
            product: None,
            serial_number: None,
        };
        let mut failure = None;
        // First poll: the port is there and does not open yet (udev has not set its rights).
        let ports = [usb_port("/dev/ttyACM0", 0x2341, 0x805a)];
        open_matching(&ports, &filter, &mut failure, |_| {
            Err::<(), _>(TransportError::Io {
                message: "/dev/ttyACM0: Permission denied".to_string(),
            })
        });
        assert!(failure.is_some());
        // Next poll: the device left. The wait then ends with NotFound, not with the old error.
        open_matching(&[], &filter, &mut failure, |_| Ok(()));
        assert_eq!(failure, None);
    }

    #[test]
    fn a_vanished_port_is_not_an_error_to_report() {
        let filter = DeviceFilter {
            vendor: 0x2341,
            product: None,
            serial_number: None,
        };
        let ports = [usb_port("/dev/ttyACM0", 0x2341, 0x805a)];
        let mut failure = None;
        let opened = open_matching(&ports, &filter, &mut failure, |_| {
            Err::<(), _>(TransportError::Disconnected)
        });
        assert_eq!(opened, None);
        assert_eq!(failure, None);
    }

    #[cfg(unix)]
    #[test]
    fn a_port_that_is_locked_is_busy_and_not_disconnected() {
        use serialport::SerialPort as _;
        let (_master, slave) = serialport::TTYPort::pair().expect("a pty pair");
        let path = slave.name().expect("the path of the slave");
        drop(slave);
        let _holder = NativeSerialPort::open(&path, 115200).expect("the first open");
        match NativeSerialPort::open(&path, 115200).err() {
            Some(TransportError::Io { message }) => {
                assert!(message.starts_with(&path), "{message}");
                assert!(message.contains("in use by another program"), "{message}");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_device_that_leaves_during_a_transfer_is_disconnected() {
        let (master, slave) = serialport::TTYPort::pair().expect("a pty pair");
        let mut port = NativeSerialPort::from_port(Box::new(slave), "slave");
        drop(master);
        let result = pollster::block_on(port.write(&[1, 2, 3]));
        assert_eq!(result, Err(TransportError::Disconnected));
    }

    #[test]
    fn opening_a_missing_port_names_it() {
        let error = NativeSerialPort::open("/dev/nanoflash-missing", 115200).err();
        match error {
            Some(nanoflash_layout::transport::TransportError::Io { message }) => {
                assert!(message.contains("/dev/nanoflash-missing"), "{message}");
                assert!(message.contains("cable"), "{message}");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_pseudo_terminal_pair_round_trips() {
        let (master, slave) = serialport::TTYPort::pair().expect("a pty pair");
        let mut a = NativeSerialPort::from_port(Box::new(master), "master");
        let mut b = NativeSerialPort::from_port(Box::new(slave), "slave");
        pollster::block_on(async {
            a.write(&[1, 2, 3]).await.expect("write");
            let mut buffer = [0u8; 8];
            let mut received = 0;
            let deadline = Instant::now() + Duration::from_secs(2);
            while received < 3 && Instant::now() < deadline {
                received += b
                    .read(&mut buffer[received..], Duration::from_millis(100))
                    .await
                    .expect("read");
            }
            assert_eq!(&buffer[..received], &[1, 2, 3]);
            assert_eq!(b.read(&mut buffer, Duration::from_millis(50)).await, Ok(0));
            // A large write after a short read timeout is not cut short.
            let big = std::vec![7u8; 4096];
            let writer = std::thread::spawn(move || pollster::block_on(a.write(&big)).map(|()| a));
            let mut total = 0;
            let deadline = Instant::now() + Duration::from_secs(5);
            while total < 4096 && Instant::now() < deadline {
                total += b
                    .read(&mut buffer, Duration::from_millis(50))
                    .await
                    .expect("read");
            }
            assert_eq!(total, 4096);
            assert!(writer.join().expect("writer").is_ok());
            assert_eq!(b.identity(), None);
        });
    }
}
