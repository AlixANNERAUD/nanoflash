//! Checks the DFU simulator of `nanoflash-testing` against `dfu-core`, a second implementation of
//! the host side of DFU.
//!
//! The tests of the engine rely on the simulator. A simulator that nobody checked could repeat a
//! mistake of the engine. `dfu-core` is a reference for behaviour only: nanoflash does not use
//! its code. `dfu-core` sleeps on the real clock, and the simulator has a virtual clock. The
//! adapter below moves the virtual clock by the real time that passed before each request.

use std::cell::RefCell;
use std::time::Instant;

use dfu_core::functional_descriptor::FunctionalDescriptor;
use dfu_core::memory_layout::MemoryLayout;
use dfu_core::synchronous::DfuSync;
use dfu_core::{DfuIo, DfuProtocol};
use nanoflash_layout::transport::{
    ControlRequest, Duration, Recipient, RequestKind, TransportError, UsbDevice,
};
use nanoflash_testing::{DfuConfiguration, DfuSimulator, Fault, SimulatedDevice};

#[derive(Debug)]
#[allow(dead_code)]
enum OracleError {
    Input(std::io::Error),
    Core(dfu_core::Error),
    Transport(TransportError),
}

impl From<std::io::Error> for OracleError {
    fn from(error: std::io::Error) -> Self {
        OracleError::Input(error)
    }
}

impl From<dfu_core::Error> for OracleError {
    fn from(error: dfu_core::Error) -> Self {
        OracleError::Core(error)
    }
}

impl From<TransportError> for OracleError {
    fn from(error: TransportError) -> Self {
        OracleError::Transport(error)
    }
}

/// The simulator seen as a `DfuIo` of `dfu-core`.
struct Adapter {
    device: RefCell<SimulatedDevice>,
    simulator: DfuSimulator,
    start: Instant,
    protocol: DfuProtocol<MemoryLayout>,
    descriptor: FunctionalDescriptor,
}

impl Adapter {
    fn new(
        simulator: &DfuSimulator,
        interface_string: &str,
        descriptor: FunctionalDescriptor,
    ) -> Adapter {
        let version = descriptor.dfu_version;
        let mut device = simulator.device();
        pollster::block_on(device.select_interface(0, 0)).expect("select the interface");
        Adapter {
            device: RefCell::new(device),
            simulator: simulator.clone(),
            start: Instant::now(),
            protocol: DfuProtocol::new(interface_string, version).expect("protocol"),
            descriptor,
        }
    }

    /// Moves the virtual clock to the real time that passed.
    fn synchronise_clock(&self) {
        let real = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
        let virtual_time = u64::try_from(self.simulator.elapsed().as_millis()).unwrap_or(u64::MAX);
        let delay = real.saturating_sub(virtual_time);
        if delay > 0 {
            pollster::block_on(self.device.borrow_mut().sleep(Duration::from_millis(delay)));
        }
    }
}

fn control(request: u8, value: u16) -> ControlRequest {
    ControlRequest {
        kind: RequestKind::Class,
        recipient: Recipient::Interface,
        request,
        value,
        index: 0,
    }
}

impl DfuIo for Adapter {
    type Read = usize;
    type Write = usize;
    type Reset = ();
    type Error = OracleError;
    type MemoryLayout = MemoryLayout;

    fn read_control(
        &self,
        _request_type: u8,
        request: u8,
        value: u16,
        buffer: &mut [u8],
    ) -> Result<usize, OracleError> {
        self.synchronise_clock();
        let mut device = self.device.borrow_mut();
        Ok(pollster::block_on(device.control_in(
            control(request, value),
            buffer,
            Duration::from_secs(5),
        ))?)
    }

    fn write_control(
        &self,
        _request_type: u8,
        request: u8,
        value: u16,
        buffer: &[u8],
    ) -> Result<usize, OracleError> {
        self.synchronise_clock();
        let mut device = self.device.borrow_mut();
        pollster::block_on(device.control_out(
            control(request, value),
            buffer,
            Duration::from_secs(5),
        ))?;
        Ok(buffer.len())
    }

    fn usb_reset(self) -> Result<(), OracleError> {
        let mut device = self.device.into_inner();
        Ok(pollster::block_on(device.reset())?)
    }

    fn protocol(&self) -> &DfuProtocol<MemoryLayout> {
        &self.protocol
    }

    fn functional_descriptor(&self) -> &FunctionalDescriptor {
        &self.descriptor
    }
}

fn descriptor(attributes: u8, transfer_size: u16, version: (u8, u8)) -> FunctionalDescriptor {
    FunctionalDescriptor {
        can_download: attributes & 1 != 0,
        can_upload: attributes & 2 != 0,
        manifestation_tolerant: attributes & 4 != 0,
        will_detach: attributes & 8 != 0,
        detach_timeout: 1000,
        transfer_size,
        dfu_version: version,
    }
}

fn image(length: usize) -> Vec<u8> {
    (0..length).map(|index| (index % 251) as u8).collect()
}

#[test]
fn dfu_core_downloads_to_a_dfu_1_1_device() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1());
    let adapter = Adapter::new(&simulator, "Firmware", descriptor(0x07, 64, (1, 0x10)));
    let data = image(300);
    DfuSync::new(adapter)
        .download_from_slice(&data)
        .expect("the download works");
    let flash = simulator.flash();
    assert_eq!(&flash[..data.len()], data.as_slice());
    assert!(flash[data.len()..].iter().all(|byte| *byte == 0xFF));
}

#[test]
fn dfu_core_downloads_to_a_dfuse_device_across_two_pages() {
    let simulator =
        DfuSimulator::new(DfuConfiguration::stm32f411().with_fault(Fault::AnswerBeforeLeaving));
    let layout = "@Internal Flash  /0x08000000/04*016Kg,01*064Kg,03*128Kg";
    let adapter = Adapter::new(&simulator, layout, descriptor(0x0b, 2048, (1, 0x1a)));
    let data = image(600);
    let mut sync = DfuSync::new(adapter);
    sync.override_address(0x0800_3F00);
    sync.download_from_slice(&data).expect("the download works");
    let flash = simulator.flash();
    assert_eq!(&flash[0x3F00..0x3F00 + data.len()], data.as_slice());
    assert!(flash[..0x3F00].iter().all(|byte| *byte == 0xFF));
    assert!(
        flash[0x3F00 + data.len()..0x8000]
            .iter()
            .all(|byte| *byte == 0xFF)
    );
    assert!(simulator.application_started());
}

#[test]
fn dfu_core_reports_the_device_that_leaves_without_an_answer() {
    // A real DfuSe device resets before it answers the status request after the leave command.
    // dfu-core reports this as an error. The flash holds the image, and the application started.
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let layout = "@Internal Flash  /0x08000000/04*016Kg,01*064Kg,03*128Kg";
    let adapter = Adapter::new(&simulator, layout, descriptor(0x0b, 2048, (1, 0x1a)));
    let data = image(100);
    let result = DfuSync::new(adapter).download_from_slice(&data);
    assert!(result.is_err());
    assert_eq!(&simulator.flash()[..data.len()], data.as_slice());
    assert!(simulator.application_started());
}
