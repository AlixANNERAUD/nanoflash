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

/// Asks the simulated device for a standard descriptor, as a host does.
fn get_descriptor(device: &mut SimulatedDevice, kind: u8, index: u8) -> Vec<u8> {
    let mut buffer = vec![0u8; 255];
    let request = ControlRequest {
        kind: RequestKind::Standard,
        recipient: Recipient::Device,
        request: 6,
        value: u16::from(kind) << 8 | u16::from(index),
        index: 0x0409,
    };
    let length =
        pollster::block_on(device.control_in(request, &mut buffer, Duration::from_secs(5)))
            .expect("read the descriptor");
    buffer.truncate(length);
    buffer
}

/// The text of a string descriptor: UTF-16, little-endian, after two bytes.
fn string_of(device: &mut SimulatedDevice, index: u8) -> String {
    let bytes = get_descriptor(device, 3, index);
    let units: Vec<u16> = bytes
        .get(2..)
        .unwrap_or_default()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    String::from_utf16(&units).expect("a valid string")
}

impl Adapter {
    /// An adapter whose descriptor and layout string come from the simulator: the functional
    /// descriptor of the configuration descriptor, and the name of the first alternate setting.
    fn new(simulator: &DfuSimulator) -> Adapter {
        let mut device = simulator.device();
        let configuration = get_descriptor(&mut device, 2, 0);
        let mut functional = None;
        let mut name_index = 0;
        let mut offset = 0;
        while let Some(&length) = configuration.get(offset) {
            let length = usize::from(length);
            let Some(entry) = configuration.get(offset..offset + length) else {
                break;
            };
            match entry.get(1) {
                // The first alternate setting names the memory.
                Some(4) if functional.is_none() && name_index == 0 => name_index = entry[8],
                Some(0x21) => functional = FunctionalDescriptor::from_bytes(entry),
                _ => {}
            }
            if length == 0 {
                break;
            }
            offset += length;
        }
        let descriptor = functional
            .expect("a functional descriptor")
            .expect("a valid functional descriptor");
        // A DFU 1.1 device has no name for its setting: dfu-core ignores the string.
        let interface_string = if name_index == 0 {
            String::from("Firmware")
        } else {
            string_of(&mut device, name_index)
        };
        let version = descriptor.dfu_version;
        pollster::block_on(device.select_interface(0, 0)).expect("select the interface");
        Adapter {
            device: RefCell::new(device),
            simulator: simulator.clone(),
            start: Instant::now(),
            protocol: DfuProtocol::new(&interface_string, version).expect("protocol"),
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

fn image(length: usize) -> Vec<u8> {
    (0..length).map(|index| (index % 251) as u8).collect()
}

#[test]
fn dfu_core_downloads_to_a_dfu_1_1_device() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1());
    let adapter = Adapter::new(&simulator);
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
    let adapter = Adapter::new(&simulator);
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
    let adapter = Adapter::new(&simulator);
    let data = image(100);
    let result = DfuSync::new(adapter).download_from_slice(&data);
    assert!(result.is_err());
    assert_eq!(&simulator.flash()[..data.len()], data.as_slice());
    assert!(simulator.application_started());
}

#[test]
fn dfu_core_downloads_several_blocks_to_a_dfuse_device() {
    // 5000 bytes are 2048, 2048 and 904 bytes: the last block is shorter than the others.
    // `dfu-core` numbers the blocks one after the other and sets the address pointer once. That
    // works only on a device that addresses a block by `wTransferSize`: on a device that follows
    // AN3156 (the length of the request) the short block lands at the wrong address, which the
    // default simulator shows. The engine of this crate sets the pointer before a short block.
    let simulator = DfuSimulator::new(
        DfuConfiguration::stm32f411()
            .with_fault(Fault::AnswerBeforeLeaving)
            .with_fault(Fault::AddressByTransferSize),
    );
    let adapter = Adapter::new(&simulator);
    let data = image(5000);
    let mut sync = DfuSync::new(adapter);
    sync.override_address(0x0800_4000);
    sync.download_from_slice(&data).expect("the download works");
    let flash = simulator.flash();
    assert_eq!(&flash[0x4000..0x4000 + data.len()], data.as_slice());
    assert!(flash[..0x4000].iter().all(|byte| *byte == 0xFF));
    assert!(
        flash[0x4000 + data.len()..0x8000]
            .iter()
            .all(|byte| *byte == 0xFF)
    );
}

#[test]
fn dfu_core_downloads_to_a_dfu_1_1_device_that_is_not_manifestation_tolerant() {
    // bitCanDnload and bitCanUpload only: after the last block the device waits for a bus reset.
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1().with_attributes(0x03));
    let adapter = Adapter::new(&simulator);
    let data = image(300);
    DfuSync::new(adapter)
        .download_from_slice(&data)
        .expect("the download works");
    let flash = simulator.flash();
    assert_eq!(&flash[..data.len()], data.as_slice());
    assert!(flash[data.len()..].iter().all(|byte| *byte == 0xFF));
}
