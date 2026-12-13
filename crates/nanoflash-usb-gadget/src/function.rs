//! The function: it answers the control requests that the kernel hands to the program, with the
//! simulator of the DFU device.
//!
//! FunctionFS gives the program a stream of events on the file `ep0`. The event `SETUP` carries
//! the setup packet of a control request that the kernel does not answer itself. A DFU request is a
//! class request to the interface, so it reaches the program. The program answers it as follows:
//!
//! - A request that reads from the device (`bmRequestType` bit 7): the program writes the answer
//!   to `ep0`. It reads from `ep0` to stall instead.
//! - A request that writes to the device with data: the program reads the data from `ep0`. It
//!   writes to `ep0` to stall instead.
//! - A request that writes without data: the program reads zero bytes from `ep0` to acknowledge,
//!   or writes to `ep0` to stall.
//!
//! One limit follows: a request with a data stage is acknowledged when the program reads the data,
//! and that is before the simulator sees the data. When the simulator then refuses the request, the
//! program cannot stall it. The simulator is in the error state, and the next `DFU_GETSTATUS`
//! tells it, so a host that checks the status sees the failure.
//!
//! The simulator has a virtual clock that moves when the host sleeps. Here the host sleeps in real
//! time, so before each request the program moves the clock by the real time that passed.
//!
//! The simulator decides what is on the bus: the application with its run-time interface, the DFU
//! mode, or nothing (the application runs and has no USB device). When that changes, the program
//! returns, and the caller builds the gadget again with the descriptors of the new device, as a
//! real device appears again after a detach or a reset.

use std::fmt;
use std::io;
use std::time::Instant;

use nanoflash_layout::transport::{ControlRequest, Duration, Recipient, RequestKind, UsbDevice};
use nanoflash_testing::DfuSimulator;

/// How long a control transfer to the simulator may take. The simulator does not wait.
const TIMEOUT: Duration = Duration::from_secs(1);
/// How long the program waits, after the host selected the configuration again, before the device
/// goes away. A real device needs a moment to start its new firmware, and the host needs a moment
/// to end its reset: a device that goes away at once can make the reset of the host fail.
const REBOOT_DELAY: Duration = Duration::from_millis(100);
/// The size of one event of FunctionFS: the setup packet of 8 bytes, the type and 3 bytes of
/// padding.
pub const EVENT_SIZE: usize = 12;

/// What is on the bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The application with its run-time DFU interface (protocol 1).
    Runtime,
    /// The DFU mode (protocol 2).
    Dfu,
    /// The application runs and shows no DFU interface: the device is not on the bus.
    Absent,
}

impl fmt::Display for Mode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Mode::Runtime => "runtime",
            Mode::Dfu => "dfu",
            Mode::Absent => "absent",
        })
    }
}

/// The mode of the simulated device now.
pub fn mode_of(simulator: &DfuSimulator) -> Mode {
    if simulator.is_in_dfu_mode() {
        Mode::Dfu
    } else if simulator.application_started() {
        Mode::Absent
    } else {
        Mode::Runtime
    }
}

/// The setup packet of a control request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Setup {
    /// `bmRequestType`.
    pub request_type: u8,
    /// `bRequest`.
    pub request: u8,
    /// `wValue`.
    pub value: u16,
    /// `wIndex`. The kernel gives the number of the interface in the function.
    pub index: u16,
    /// `wLength`.
    pub length: u16,
}

impl Setup {
    fn parse(bytes: &[u8]) -> Option<Setup> {
        let word = |at: usize| Some(u16::from_le_bytes([*bytes.get(at)?, *bytes.get(at + 1)?]));
        Some(Setup {
            request_type: *bytes.first()?,
            request: *bytes.get(1)?,
            value: word(2)?,
            index: word(4)?,
            length: word(6)?,
        })
    }

    /// Whether the data stage goes from the device to the host.
    pub fn device_to_host(&self) -> bool {
        self.request_type & 0x80 != 0
    }

    /// The request as the simulator takes it. A reserved kind or recipient gives `None`.
    pub fn control_request(&self) -> Option<ControlRequest> {
        let kind = match self.request_type >> 5 & 0b11 {
            0 => RequestKind::Standard,
            1 => RequestKind::Class,
            2 => RequestKind::Vendor,
            _ => return None,
        };
        let recipient = match self.request_type & 0x1f {
            0 => Recipient::Device,
            1 => Recipient::Interface,
            2 => Recipient::Endpoint,
            3 => Recipient::Other,
            _ => return None,
        };
        Some(ControlRequest {
            kind,
            recipient,
            request: self.request,
            value: self.value,
            index: self.index,
        })
    }
}

/// An event of FunctionFS (`struct usb_functionfs_event`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The function was bound to a controller.
    Bind,
    /// The function was unbound.
    Unbind,
    /// The host selected a configuration or an alternate setting of the function.
    Enable,
    /// The host reset the bus, or removed the configuration.
    Disable,
    /// A control request that the program answers.
    Setup(Setup),
    /// The bus is suspended.
    Suspend,
    /// The bus resumed.
    Resume,
    /// An event of another type, or a setup packet that is too short.
    Unknown(u8),
}

/// Reads the events from the bytes that one read of `ep0` gave.
pub fn parse_events(bytes: &[u8]) -> Vec<Event> {
    bytes
        .as_chunks::<EVENT_SIZE>()
        .0
        .iter()
        .map(|chunk| match chunk.get(8) {
            Some(0) => Event::Bind,
            Some(1) => Event::Unbind,
            Some(2) => Event::Enable,
            Some(3) => Event::Disable,
            Some(4) => Setup::parse(chunk.as_slice()).map_or(Event::Unknown(4), Event::Setup),
            Some(5) => Event::Suspend,
            Some(6) => Event::Resume,
            other => Event::Unknown(other.copied().unwrap_or(u8::MAX)),
        })
        .collect()
}

/// The file `ep0` of FunctionFS. A fake takes its place in the tests.
pub trait Endpoint0 {
    /// Waits for events.
    fn read_events(&mut self) -> io::Result<Vec<Event>>;
    /// Reads the data stage of a request that writes to the device. A length of 0 acknowledges a
    /// request that has no data stage.
    fn read_data(&mut self, length: usize) -> io::Result<Vec<u8>>;
    /// Writes the data stage of a request that reads from the device.
    fn write_data(&mut self, data: &[u8]) -> io::Result<()>;
    /// Stalls the pending request.
    fn stall(&mut self, setup: &Setup) -> io::Result<()>;
}

/// Why `Function::run` returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// The function was unbound: the test ends, or someone removed the gadget.
    Unbound,
    /// What is on the bus changed. The caller builds the gadget again for `mode_of`.
    ModeChanged,
}

/// The function: the simulator, and the real time that the simulator has seen.
pub struct Function {
    simulator: DfuSimulator,
    mode: Mode,
    /// The real time that the virtual clock of the simulator reached.
    clock: Instant,
    /// The host reset the bus and that changed the mode. The program waits for the host to select
    /// the configuration again before it lets the device go away, so that the reset of the host
    /// ends well.
    change_after_enable: bool,
}

impl Function {
    /// A function that serves `simulator`.
    pub fn new(simulator: DfuSimulator) -> Function {
        let mode = mode_of(&simulator);
        Function {
            simulator,
            mode,
            clock: Instant::now(),
            change_after_enable: false,
        }
    }

    /// The mode that the gadget was built for.
    #[cfg(test)]
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Records that the caller built the gadget for the mode that the simulator has now.
    pub fn rebuilt(&mut self) -> Mode {
        self.mode = mode_of(&self.simulator);
        self.change_after_enable = false;
        self.clock = Instant::now();
        self.mode
    }

    /// Moves the virtual clock of the simulator by the real time that passed.
    fn advance_clock(&mut self) {
        let milliseconds = u64::try_from(self.clock.elapsed().as_millis()).unwrap_or(u64::MAX);
        if milliseconds > 0 {
            let mut device = self.simulator.device();
            pollster::block_on(device.sleep(Duration::from_millis(milliseconds)));
            self.clock += Duration::from_millis(milliseconds);
        }
    }

    /// Answers events until the function is unbound or the mode changes.
    pub fn run(&mut self, endpoint: &mut impl Endpoint0) -> io::Result<Exit> {
        loop {
            for event in endpoint.read_events()? {
                match event {
                    Event::Unbind => return Ok(Exit::Unbound),
                    Event::Setup(setup) => {
                        self.setup(endpoint, setup)?;
                        if mode_of(&self.simulator) != self.mode {
                            return Ok(Exit::ModeChanged);
                        }
                    }
                    Event::Disable => self.bus_reset(),
                    Event::Enable if self.change_after_enable => {
                        // The kernel and the host still finish the reset when the event comes.
                        std::thread::sleep(REBOOT_DELAY);
                        return Ok(Exit::ModeChanged);
                    }
                    Event::Bind
                    | Event::Enable
                    | Event::Suspend
                    | Event::Resume
                    | Event::Unknown(_) => {}
                }
            }
        }
    }

    /// The host reset the bus: the device resets as a real one does. The reset comes before the
    /// clock moves. A detach request gives the host a few hundred milliseconds to reset the bus,
    /// and the program only learns of the reset after the kernel and the host did their work.
    fn bus_reset(&mut self) {
        let mut device = self.simulator.device();
        let _ = pollster::block_on(device.reset());
        self.advance_clock();
        if mode_of(&self.simulator) != self.mode {
            self.change_after_enable = true;
        }
    }

    /// Answers one control request.
    fn setup(&mut self, endpoint: &mut impl Endpoint0, setup: Setup) -> io::Result<()> {
        self.advance_clock();
        let Some(request) = setup.control_request() else {
            return endpoint.stall(&setup);
        };
        let mut device = self.simulator.device();
        let length = usize::from(setup.length);
        if setup.device_to_host() {
            let mut buffer = vec![0u8; length];
            match pollster::block_on(device.control_in(request, &mut buffer, TIMEOUT)) {
                Ok(received) => endpoint.write_data(buffer.get(..received).unwrap_or(&buffer)),
                Err(_) => endpoint.stall(&setup),
            }
        } else if length == 0 {
            match pollster::block_on(device.control_out(request, &[], TIMEOUT)) {
                Ok(()) => endpoint.read_data(0).map(drop),
                Err(_) => endpoint.stall(&setup),
            }
        } else {
            // The read acknowledges the request, so the simulator cannot stall it any more. The
            // host cancelled the data stage when the read gives less than the host announced
            // (the kernel then gives the error `EIDRM`). The simulator must not see the request:
            // an empty download is the leave command of DfuSe and the end of a DFU 1.1 download.
            let data = endpoint.read_data(length)?;
            if data.len() == length {
                let _ = pollster::block_on(device.control_out(request, &data, TIMEOUT));
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Call, Fake};
    use nanoflash_testing::{DfuConfiguration, Operation};

    fn class_in(request: u8, value: u16, length: u16) -> Event {
        Event::Setup(Setup {
            request_type: 0xa1,
            request,
            value,
            index: 0,
            length,
        })
    }

    fn class_out(request: u8, value: u16, length: u16) -> Event {
        Event::Setup(Setup {
            request_type: 0x21,
            request,
            value,
            index: 0,
            length,
        })
    }

    fn serve(simulator: &DfuSimulator, fake: &mut Fake) -> Exit {
        Function::new(simulator.clone()).run(fake).unwrap()
    }

    #[test]
    fn a_setup_packet_has_the_fields_of_its_bytes() {
        let mut event = [0u8; EVENT_SIZE];
        event[..8].copy_from_slice(&[0xa1, 3, 0x34, 0x12, 0x78, 0x56, 6, 0]);
        event[8] = 4;
        assert_eq!(
            parse_events(&event),
            [Event::Setup(Setup {
                request_type: 0xa1,
                request: 3,
                value: 0x1234,
                index: 0x5678,
                length: 6
            })]
        );
        let setup = Setup::parse(&event).unwrap();
        assert!(setup.device_to_host());
        assert_eq!(
            setup.control_request(),
            Some(ControlRequest {
                kind: RequestKind::Class,
                recipient: Recipient::Interface,
                request: 3,
                value: 0x1234,
                index: 0x5678
            })
        );
    }

    #[test]
    fn the_types_of_the_events_and_odd_bytes_are_read_without_a_panic() {
        let mut bytes = vec![0u8; EVENT_SIZE * 8];
        for (number, kind) in [0u8, 1, 2, 3, 5, 6, 9, 4].into_iter().enumerate() {
            bytes[number * EVENT_SIZE + 8] = kind;
        }
        let events = parse_events(&bytes);
        assert_eq!(events[0], Event::Bind);
        assert_eq!(events[1], Event::Unbind);
        assert_eq!(events[2], Event::Enable);
        assert_eq!(events[3], Event::Disable);
        assert_eq!(events[4], Event::Suspend);
        assert_eq!(events[5], Event::Resume);
        assert_eq!(events[6], Event::Unknown(9));
        // A setup packet of zeros is a valid packet.
        assert!(matches!(events[7], Event::Setup(_)));
        // A part of an event is dropped.
        assert_eq!(parse_events(&bytes[..EVENT_SIZE - 1]), []);
        // A reserved kind has no request for the simulator.
        let reserved = Setup {
            request_type: 0x60,
            request: 0,
            value: 0,
            index: 0,
            length: 0,
        };
        assert_eq!(reserved.control_request(), None);
        let reserved = Setup {
            request_type: 0x24,
            ..reserved
        };
        assert_eq!(reserved.control_request(), None);
    }

    #[test]
    fn the_status_of_a_device_in_the_dfu_mode_is_answered() {
        let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
        let mut fake = Fake::default();
        fake.events.push_back(vec![class_in(3, 0, 6)]);
        assert_eq!(serve(&simulator, &mut fake), Exit::Unbound);
        // bStatus 0, poll timeout 0, dfuIDLE (2), iString 0.
        assert_eq!(fake.calls, [Call::Write(vec![0, 0, 0, 0, 2, 0])]);
    }

    #[test]
    fn a_request_that_the_device_stalls_is_stalled() {
        let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
        let mut fake = Fake::default();
        // DFU_UPLOAD of block 1 stalls on a DfuSe device, and a request that DFU does not have
        // stalls.
        fake.events
            .push_back(vec![class_in(2, 1, 64), class_in(0x42, 0, 6)]);
        serve(&simulator, &mut fake);
        assert_eq!(fake.calls, [Call::Stall, Call::Stall]);
    }

    #[test]
    fn a_request_with_no_data_is_acknowledged_or_stalled() {
        let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
        let mut fake = Fake::default();
        // DFU_ABORT in dfuIDLE is fine. DFU_CLRSTATUS outside dfuERROR stalls.
        fake.events
            .push_back(vec![class_out(6, 0, 0), class_out(4, 0, 0)]);
        serve(&simulator, &mut fake);
        assert_eq!(fake.calls, [Call::Read(0), Call::Stall]);
        assert_eq!(
            simulator.operations(),
            [Operation::Abort, Operation::ClearStatus]
        );
    }

    #[test]
    fn a_command_of_a_download_reaches_the_simulator_after_the_device_finished_its_work() {
        let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
        let mut fake = Fake::default();
        // The command set address pointer (0x21) goes in block 0. The status request starts
        // it, and the device is busy for a while, so the host asks again after it slept.
        fake.data.push_back(vec![0x21, 0x00, 0x00, 0x00, 0x08]);
        fake.events.push_back(vec![class_out(1, 0, 5)]);
        fake.events.push_back(vec![class_in(3, 0, 6)]);
        fake.events.push_back(vec![class_in(3, 0, 6)]);
        fake.delay = Duration::from_millis(20);
        assert_eq!(serve(&simulator, &mut fake), Exit::Unbound);
        assert_eq!(simulator.pointer(), 0x0800_0000);
        assert_eq!(fake.calls.first(), Some(&Call::Read(5)));
        // bStatus 0 and dfuDNLOAD-IDLE (5) in the last answer.
        let Some(Call::Write(last)) = fake.calls.last() else {
            panic!("no answer: {:?}", fake.calls);
        };
        assert_eq!(last.get(4), Some(&5));
    }

    #[test]
    fn a_cancelled_data_stage_does_not_reach_the_simulator() {
        let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
        let mut fake = Fake::default();
        // The fake gives no data, as `ep0` does for a request that the host cancelled.
        fake.events.push_back(vec![class_out(1, 0, 5)]);
        assert_eq!(serve(&simulator, &mut fake), Exit::Unbound);
        assert_eq!(fake.calls, [Call::Read(5)]);
        assert_eq!(simulator.operations(), []);
        // A data stage that is shorter than the host announced is not a good request either.
        let mut fake = Fake::default();
        fake.data.push_back(vec![0x21, 0x00]);
        fake.events.push_back(vec![class_out(1, 0, 5)]);
        serve(&simulator, &mut fake);
        assert_eq!(simulator.operations(), []);
    }

    #[test]
    fn the_leave_command_changes_the_mode_to_absent() {
        let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
        let mut function = Function::new(simulator.clone());
        assert_eq!(function.mode(), Mode::Dfu);
        let mut fake = Fake::default();
        // The device leaves when the host asks for the status after the empty block of a DfuSe
        // device; the status request then fails.
        fake.events.push_back(vec![class_out(1, 0, 0)]);
        fake.events.push_back(vec![class_in(3, 0, 6)]);
        let exit = function.run(&mut fake).unwrap();
        assert_eq!(exit, Exit::ModeChanged);
        assert_eq!(fake.calls.last(), Some(&Call::Stall));
        assert_eq!(mode_of(&simulator), Mode::Absent);
        assert_eq!(function.rebuilt(), Mode::Absent);
    }

    #[test]
    fn a_detach_of_a_device_that_detaches_itself_changes_the_mode_at_once() {
        let simulator = DfuSimulator::new(DfuConfiguration::stm32f411().in_runtime_mode());
        let mut function = Function::new(simulator.clone());
        assert_eq!(function.mode(), Mode::Runtime);
        let mut fake = Fake::default();
        fake.events.push_back(vec![class_out(0, 255, 0)]);
        assert_eq!(function.run(&mut fake).unwrap(), Exit::ModeChanged);
        assert_eq!(fake.calls, [Call::Read(0)]);
        assert_eq!(function.rebuilt(), Mode::Dfu);
    }

    #[test]
    fn a_detach_that_needs_a_bus_reset_changes_the_mode_after_the_host_selected_the_configuration()
    {
        // 0x03: download and upload, no bitWillDetach.
        let configuration = DfuConfiguration::stm32f411()
            .in_runtime_mode()
            .with_attributes(0x03);
        let simulator = DfuSimulator::new(configuration);
        let mut function = Function::new(simulator.clone());
        let mut fake = Fake::default();
        fake.events.push_back(vec![class_out(0, 255, 0)]);
        // The detach does not change the bus. The reset of the host does, but the program waits
        // for the host to select the configuration.
        fake.events.push_back(vec![Event::Disable]);
        fake.events.push_back(vec![Event::Suspend]);
        fake.events.push_back(vec![Event::Enable]);
        assert_eq!(function.run(&mut fake).unwrap(), Exit::ModeChanged);
        assert_eq!(fake.calls, [Call::Read(0)]);
        assert!(fake.events.is_empty());
        assert_eq!(function.rebuilt(), Mode::Dfu);
        assert!(simulator.operations().contains(&Operation::Reset));
    }

    #[test]
    fn a_reset_that_does_not_change_the_mode_keeps_the_function() {
        let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
        let mut function = Function::new(simulator.clone());
        let mut fake = Fake::default();
        fake.events.push_back(vec![Event::Disable, Event::Enable]);
        fake.events.push_back(vec![class_in(3, 0, 6)]);
        assert_eq!(function.run(&mut fake).unwrap(), Exit::Unbound);
        assert_eq!(fake.calls.len(), 1);
    }

    #[test]
    fn the_clock_of_the_simulator_follows_real_time() {
        let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
        let mut function = Function::new(simulator.clone());
        std::thread::sleep(Duration::from_millis(30));
        let mut fake = Fake::default();
        fake.events.push_back(vec![class_in(3, 0, 6)]);
        function.run(&mut fake).unwrap();
        assert!(simulator.elapsed() >= Duration::from_millis(30));
    }
}
