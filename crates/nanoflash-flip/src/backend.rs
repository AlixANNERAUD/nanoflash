//! Connecting to the FLIP interface of an ATmega16U2 through the requests of `nanoflash-dfu`.

use alloc::format;
use alloc::string::String;

use nanoflash_backend::backend::{Backend, ChipInformation, Progress, ReadSink, Region, Segment};
use nanoflash_backend::error::Error;
use nanoflash_layout::manifest::{Protocol, ResetSequence};
use nanoflash_layout::transport::UsbDevice;

use crate::{APPLICATION_SIZE, FLASH_SIZE, device_error, interface, map_error};

mod flash;
#[cfg(test)]
mod tests_flash;

/// The USB vendor identifier of Atmel.
const VENDOR_ID: u16 = 0x03eb;
/// The product identifier of the ATmega16U2 in DFU mode.
const ATMEGA16U2_PRODUCT_ID: u16 = 0x2fef;

/// A connection to the FLIP interface of an ATmega16U2.
pub struct FlipBackend<D: UsbDevice> {
    device: D,
    interface: Option<u8>,
    transaction: u16,
    /// Whether a chip erase ran and nothing wrote the application since.
    erased: bool,
    /// Whether a chip erase ran in this connection: read protection is off then.
    has_erased: bool,
    /// Whether a chip erase request was sent in this connection: after that the application can
    /// be partly erased or written.
    erase_sent: bool,
}

impl<D: UsbDevice> FlipBackend<D> {
    /// A backend over `device`, a device in FLIP DFU mode. A FLIP board has no reset sequence
    /// into its bootloader: only no reset or the reset `none` apply.
    pub fn new(device: D, reset: Option<ResetSequence>) -> Result<Self, Error> {
        match reset {
            None | Some(ResetSequence::None) => Ok(FlipBackend {
                device,
                interface: None,
                transaction: 0,
                erased: false,
                has_erased: false,
                erase_sent: false,
            }),
            Some(sequence) => Err(Error::UnsupportedReset {
                protocol: Protocol::Flip,
                reset: sequence.name().into(),
            }),
        }
    }

    pub(super) fn require_connected(&self) -> Result<u8, Error> {
        self.interface.ok_or(Error::NotConnected {
            protocol: Protocol::Flip,
        })
    }

    pub(super) fn next_block(&mut self) -> u16 {
        let block = self.transaction;
        self.transaction = self.transaction.wrapping_add(1);
        block
    }

    /// Whether the application may be started after a failed operation. It is false once this
    /// connection sent a chip erase: the application may be partly erased or written, so a
    /// failure must leave the board in its bootloader instead of starting it.
    #[doc(hidden)]
    pub fn starts_after_failure(&self) -> bool {
        !self.erase_sent
    }

    /// Finds the FLIP interface, selects it and brings the device to `dfuIDLE`.
    ///
    /// # Errors
    ///
    /// Returns an error for a device that is not an ATmega16U2, has no FLIP interface, answers
    /// an invalid configuration descriptor or refuses the DFU requests.
    pub async fn connect(&mut self) -> Result<ChipInformation, Error> {
        self.interface = None;
        self.transaction = 0;
        self.erased = false;
        self.has_erased = false;
        self.erase_sent = false;
        let identity = self.device.identity();
        if (identity.vendor, identity.product) != (VENDOR_ID, ATMEGA16U2_PRODUCT_ID) {
            return Err(device_error(format!(
                "the USB device {:04x}:{:04x} is not an ATmega16U2 ({VENDOR_ID:04x}:{ATMEGA16U2_PRODUCT_ID:04x}): only the ATmega16U2 is supported",
                identity.vendor, identity.product
            )));
        }
        let descriptor = interface::read_configuration(&mut self.device).await?;
        let found = interface::find(&descriptor)?;
        self.device
            .select_interface(found.number, 0)
            .await
            .map_err(|error| {
                Error::from(error).during(|| String::from("selecting the FLIP interface"))
            })?;
        nanoflash_dfu::request::to_idle(&mut self.device, found.number)
            .await
            .map_err(map_error)?;
        self.interface = Some(found.number);
        Ok(ChipInformation {
            protocol: Protocol::Flip,
            chip: String::from("atmega16u2"),
            flash_size: Some(FLASH_SIZE),
            secure_download_mode: false,
            usb: Some(identity),
            writable_from: None,
            writable_to: Some(APPLICATION_SIZE),
            erases_to_end: false,
        })
    }
}

impl<D: UsbDevice> Backend for FlipBackend<D> {
    async fn connect(&mut self) -> Result<ChipInformation, Error> {
        FlipBackend::connect(self).await
    }

    async fn erase(&mut self, region: Region, progress: &mut dyn Progress) -> Result<(), Error> {
        FlipBackend::erase(self, region, progress).await
    }

    async fn write(
        &mut self,
        segments: &[Segment<'_>],
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        FlipBackend::write(self, segments, progress).await
    }

    async fn verify(
        &mut self,
        segments: &[Segment<'_>],
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        FlipBackend::verify(self, segments, progress).await
    }

    async fn read(
        &mut self,
        region: Region,
        sink: &mut dyn ReadSink,
        progress: &mut dyn Progress,
    ) -> Result<(), Error> {
        FlipBackend::read(self, region, sink, progress).await
    }

    async fn reset_to_application(&mut self) -> Result<(), Error> {
        FlipBackend::reset_to_application(self).await
    }

    fn check_plan(
        &self,
        erase_all: Option<Region>,
        erases: &[Region],
        segments: &[Segment<'_>],
    ) -> Result<(), Error> {
        FlipBackend::check_plan(self, erase_all, erases, segments)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;
    use alloc::vec::Vec;

    use nanoflash_backend::error::ErrorClass;
    use nanoflash_layout::transport::{
        ControlRequest, DeviceFilter, Duration, InterfaceFilter, Recipient, RequestKind,
        TransportError, UsbFilter, UsbIdentity, UsbProvider,
    };
    use nanoflash_testing::{FlipConfiguration, FlipOperation, FlipSimulator};
    use pollster::block_on;

    const TIMEOUT: Duration = Duration::from_secs(1);
    const CAPTURE: [u8; 27] = [
        9, 2, 27, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 0, 0xfe, 1, 2, 0, 9, 0x21, 3, 0, 0, 0, 0x0c, 0,
        1,
    ];

    struct MockDevice {
        identity: UsbIdentity,
        configuration: Vec<u8>,
        total: u16,
        status: [u8; 6],
    }

    impl MockDevice {
        fn new(configuration: &[u8], total: Option<u16>, status: [u8; 6]) -> MockDevice {
            MockDevice {
                identity: UsbIdentity {
                    vendor: VENDOR_ID,
                    product: ATMEGA16U2_PRODUCT_ID,
                    serial_number: None,
                },
                configuration: configuration.to_vec(),
                total: total.unwrap_or(u16::try_from(configuration.len()).unwrap_or(u16::MAX)),
                status,
            }
        }
    }

    impl UsbDevice for MockDevice {
        async fn control_in(
            &mut self,
            request: ControlRequest,
            buffer: &mut [u8],
            _timeout: Duration,
        ) -> Result<usize, TransportError> {
            let bytes = if (
                request.kind,
                request.recipient,
                request.request,
                request.value,
            ) == (RequestKind::Standard, Recipient::Device, 6, 0x0200)
            {
                if buffer.len() == 9 {
                    let [low, high] = self.total.to_le_bytes();
                    vec![9, 2, low, high, 0, 1, 0, 0x80, 50]
                } else {
                    self.configuration.clone()
                }
            } else if request.kind == RequestKind::Class
                && request.recipient == Recipient::Interface
                && request.index == 0
                && request.request == 3
            {
                self.status.to_vec()
            } else {
                return Err(TransportError::Stall);
            };
            let count = bytes.len().min(buffer.len());
            buffer[..count].copy_from_slice(&bytes[..count]);
            Ok(count)
        }

        async fn control_out(
            &mut self,
            _request: ControlRequest,
            _data: &[u8],
            _timeout: Duration,
        ) -> Result<(), TransportError> {
            Ok(())
        }

        async fn select_interface(
            &mut self,
            _interface: u8,
            _alternate: u8,
        ) -> Result<(), TransportError> {
            Ok(())
        }

        async fn reset(&mut self) -> Result<(), TransportError> {
            Err(TransportError::Io {
                message: "the mock device has no bus reset".to_string(),
            })
        }

        async fn sleep(&mut self, _duration: Duration) {}

        fn identity(&self) -> UsbIdentity {
            self.identity.clone()
        }
    }

    #[test]
    fn connect_to_the_simulator_reports_the_atmega16u2() {
        let simulator = FlipSimulator::new(FlipConfiguration::atmega16u2());
        let mut provider = simulator.provider();
        let filter = UsbFilter::new(DeviceFilter {
            vendor: VENDOR_ID,
            product: Some(ATMEGA16U2_PRODUCT_ID),
            serial_number: None,
        })
        .with_interface(InterfaceFilter::new(0xfe).with_subclass(1).with_protocol(2));
        let device = block_on(provider.open(&filter, TIMEOUT)).expect("the device opens");
        let mut backend = FlipBackend::new(device, Some(ResetSequence::None)).expect("the reset");
        let information = block_on(backend.connect()).expect("connect");
        assert_eq!(
            information,
            ChipInformation {
                protocol: Protocol::Flip,
                chip: "atmega16u2".to_string(),
                flash_size: Some(16 * 1024),
                secure_download_mode: false,
                usb: Some(UsbIdentity {
                    vendor: VENDOR_ID,
                    product: ATMEGA16U2_PRODUCT_ID,
                    serial_number: None,
                }),
                writable_from: None,
                writable_to: Some(12 * 1024),
                erases_to_end: false,
            }
        );
        let operations = simulator.operations();
        assert!(operations.contains(&FlipOperation::Select {
            interface: 0,
            alternate: 0,
        }));
        assert!(operations.contains(&FlipOperation::Status));
    }

    #[test]
    fn connect_accepts_the_atmel_interface_protocol() {
        let simulator = FlipSimulator::new(FlipConfiguration::atmega16u2_atmel());
        let mut provider = simulator.provider();
        let filter = UsbFilter::new(DeviceFilter {
            vendor: VENDOR_ID,
            product: Some(ATMEGA16U2_PRODUCT_ID),
            serial_number: None,
        })
        .with_interface(InterfaceFilter::new(0xfe).with_subclass(1).with_protocol(0));
        let device = block_on(provider.open(&filter, TIMEOUT)).expect("the device opens");
        let mut backend = FlipBackend::new(device, Some(ResetSequence::None)).expect("the reset");
        let information = block_on(backend.connect()).expect("connect");
        assert_eq!(information.protocol, Protocol::Flip);
        assert_eq!(information.chip, "atmega16u2");
        assert_eq!(information.flash_size, Some(16 * 1024));
        assert_eq!(information.writable_to, Some(12 * 1024));
    }

    #[test]
    fn only_no_reset_or_none_is_accepted() {
        let simulator = FlipSimulator::new(FlipConfiguration::atmega16u2());
        assert!(FlipBackend::new(simulator.device(), None).is_ok());
        assert!(FlipBackend::new(simulator.device(), Some(ResetSequence::None)).is_ok());
        match FlipBackend::new(simulator.device(), Some(ResetSequence::Touch1200)) {
            Ok(_) => panic!("a reset that does not apply must be refused"),
            Err(error) => {
                assert!(matches!(
                    error,
                    Error::UnsupportedReset {
                        protocol: Protocol::Flip,
                        ..
                    }
                ));
                assert_eq!(error.class(), ErrorClass::Input);
                assert!(error.to_string().contains("touch-1200"), "{error}");
            }
        }
    }

    #[test]
    fn connect_refuses_another_chip() {
        let mut device = MockDevice::new(&CAPTURE, None, [0, 0, 0, 0, 2, 0]);
        device.identity.product = 0x2fee;
        let mut backend = FlipBackend::new(device, None).expect("the backend");
        let error = block_on(backend.connect()).expect_err("another chip");
        assert!(matches!(error, Error::Flip { .. }));
        assert_eq!(error.class(), ErrorClass::Device);
        let text = error.to_string();
        assert!(text.contains("03eb:2fee"), "{text}");
        assert!(text.contains("ATmega16U2"), "{text}");
    }

    #[test]
    fn connect_refuses_a_missing_interface_or_an_invalid_descriptor() {
        let mut no_flip = CAPTURE;
        no_flip[14] = 0xff;
        no_flip[15] = 0;
        no_flip[16] = 0;
        let cases: [(&[u8], Option<u16>, &str); 3] = [
            (&no_flip, None, "no FLIP interface"),
            (&CAPTURE, Some(4096), "says 4096 bytes"),
            (&CAPTURE, None, "passes its end"),
        ];
        for (configuration, total, expected) in cases {
            let mut configuration = configuration.to_vec();
            if expected == "passes its end" {
                configuration[9] = 40;
            }
            let device = MockDevice::new(&configuration, total, [0, 0, 0, 0, 2, 0]);
            let mut backend = FlipBackend::new(device, None).expect("the backend");
            let error = block_on(backend.connect()).expect_err("the descriptor is refused");
            assert!(matches!(error, Error::Flip { .. }));
            assert_eq!(error.class(), ErrorClass::Device);
            assert!(error.to_string().contains(expected), "{error}");
        }
    }

    #[test]
    fn a_dfu_error_from_to_idle_becomes_a_flip_error() {
        let device = MockDevice::new(&CAPTURE, None, [0, 0, 0, 0, 0, 0]);
        let mut backend = FlipBackend::new(device, None).expect("the backend");
        let error = block_on(backend.connect()).expect_err("the application state is refused");
        match error {
            Error::Flip { message, class } => {
                assert_eq!(class, ErrorClass::Device);
                assert!(message.contains("appIDLE"), "{message}");
            }
            other => panic!("expected a FLIP error, got {other:?}"),
        }
    }
}
