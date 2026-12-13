//! The real flash code of nanoflash over the function, without a kernel.
//!
//! A bridge takes the place of the USB stack: it turns each control request of the host side
//! into a setup packet, hands it to the function as FunctionFS does, and turns what the function
//! wrote to `ep0` back into the answer of the request. The bridge also does what the kernel does
//! without the program: it answers `GET_DESCRIPTOR`, and it shows the device that is on the bus
//! after the function reports a change of mode (a new device, so an old handle fails).
//!
//! These tests check the parts of the program that the kernel does not touch: the setup packets,
//! the direction of each stage, the answers, the clock, and the order of the events of a detach
//! and of a bus reset. They do not check the kernel.

use std::cell::{RefCell, RefMut};
use std::collections::BTreeMap;
use std::rc::Rc;

use nanoflash::Error;
use nanoflash::flash::{FlashOptions, FlashReport, Hooks, flash_usb};
use nanoflash::manifest::Manifest;
use nanoflash::testing::{DfuConfiguration, DfuSimulator, MemorySource, Operation};
use nanoflash::transport::{
    ControlRequest, Duration, RequestKind, TransportError, UsbDevice, UsbFilter, UsbIdentity,
    UsbInterface, UsbProvider,
};

use crate::function::{Event, Exit, Function, Mode, Setup, mode_of};
use crate::testing::{Call, Fake};

const LAYOUT: &str = r#"
[flash]
size = "512 KiB"
base-address = 0x0800_0000

[[partition]]
name = "application"
role = "firmware"
offset = 0
size = "384 KiB"

[[partition]]
name = "storage"
role = "storage"
size = "128 KiB"
"#;

const DFUSE: &str = r#"
[[board]]
identifier = "black-pill"
protocol = "dfu"
chip = "stm32f411"
layout = "layout.toml"
reset = "none"
bootloader-devices = [{ vendor = 0x0483, product = 0xdf11 }]
[[board.image]]
partition = "application"
path = "application.bin"
"#;

const RUNTIME: &str = r#"
[[board]]
identifier = "black-pill"
protocol = "dfu"
chip = "stm32f411"
layout = "layout.toml"
reset = "dfu-detach"
application-devices = [{ vendor = 0x0483, product = 0x5740 }]
bootloader-devices = [{ vendor = 0x0483, product = 0xdf11 }]
[[board.image]]
partition = "application"
path = "application.bin"
"#;

const PLAIN: &str = r#"
[[board]]
identifier = "bare"
protocol = "dfu"
chip = "dfu"
reset = "none"
bootloader-devices = [{ vendor = 0x1209, product = 0x0002 }]
[[board.image]]
offset = 0
path = "application.bin"
"#;

fn application() -> Vec<u8> {
    (0..5000u32).map(|index| (index % 251) as u8).collect()
}

/// The function, its simulator and its `ep0`, and how many times the device appeared.
struct World {
    simulator: DfuSimulator,
    function: Function,
    endpoint: Fake,
    generation: u32,
    rebuild: bool,
}

type Shared = Rc<RefCell<World>>;

impl World {
    /// Gives the events to the function, as one read of `ep0` does.
    fn deliver(&mut self, events: Vec<Event>) {
        self.endpoint.calls.clear();
        self.endpoint.events.push_back(events);
        let exit = self.function.run(&mut self.endpoint).unwrap();
        if exit == Exit::ModeChanged {
            self.generation += 1;
            self.rebuild = true;
        }
    }
}

struct Bridge {
    world: Shared,
    generation: u32,
    identity: UsbIdentity,
}

impl Bridge {
    /// The world, when this handle is the device that is on the bus.
    fn on_the_bus(&self) -> Result<RefMut<'_, World>, TransportError> {
        let world = self.world.borrow_mut();
        if world.generation != self.generation || mode_of(&world.simulator) == Mode::Absent {
            Err(TransportError::Disconnected)
        } else {
            Ok(world)
        }
    }
}

fn setup(request: ControlRequest, device_to_host: bool, length: usize) -> Event {
    Event::Setup(Setup {
        request_type: request.request_type(device_to_host),
        request: request.request,
        value: request.value,
        index: request.index,
        length: u16::try_from(length).unwrap(),
    })
}

impl UsbDevice for Bridge {
    async fn control_in(
        &mut self,
        request: ControlRequest,
        buffer: &mut [u8],
        timeout: Duration,
    ) -> Result<usize, TransportError> {
        if request.kind == RequestKind::Standard {
            // The kernel answers this one, from the descriptors that the program wrote.
            let mut device = self.on_the_bus()?.simulator.device();
            return device.control_in(request, buffer, timeout).await;
        }
        let mut world = self.on_the_bus()?;
        world.deliver(vec![setup(request, true, buffer.len())]);
        match world.endpoint.calls.last() {
            Some(Call::Write(data)) => {
                let target = buffer.get_mut(..data.len()).unwrap();
                target.copy_from_slice(data);
                Ok(data.len())
            }
            _ => Err(TransportError::Stall),
        }
    }

    async fn control_out(
        &mut self,
        request: ControlRequest,
        data: &[u8],
        _timeout: Duration,
    ) -> Result<(), TransportError> {
        let mut world = self.on_the_bus()?;
        world.endpoint.data.push_back(data.to_vec());
        world.deliver(vec![setup(request, false, data.len())]);
        match world.endpoint.calls.last() {
            Some(Call::Stall) => Err(TransportError::Stall),
            _ => Ok(()),
        }
    }

    async fn select_interface(
        &mut self,
        _interface: u8,
        _alternate: u8,
    ) -> Result<(), TransportError> {
        self.on_the_bus().map(drop)
    }

    async fn reset(&mut self) -> Result<(), TransportError> {
        let mut world = self.on_the_bus()?;
        // A reset of the bus: the function is disabled, and the host selects the configuration.
        world.deliver(vec![Event::Disable, Event::Enable]);
        Ok(())
    }

    async fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }

    fn identity(&self) -> UsbIdentity {
        self.identity.clone()
    }
}

struct Provider {
    world: Shared,
}

impl UsbProvider for Provider {
    type Device = Bridge;

    async fn open(
        &mut self,
        filter: &UsbFilter,
        _timeout: Duration,
    ) -> Result<Bridge, TransportError> {
        let mut world = self.world.borrow_mut();
        let mode = mode_of(&world.simulator);
        let protocol = match mode {
            Mode::Runtime => 1,
            Mode::Dfu => 2,
            Mode::Absent => {
                return Err(TransportError::NotFound {
                    filter: filter.to_string(),
                });
            }
        };
        let identity = world.simulator.device().identity();
        if !filter.matches(&identity, &[UsbInterface::new(0xfe, 1, protocol)]) {
            return Err(TransportError::NotFound {
                filter: filter.to_string(),
            });
        }
        if world.rebuild {
            world.function.rebuilt();
            world.rebuild = false;
        }
        Ok(Bridge {
            world: Rc::clone(&self.world),
            generation: world.generation,
            identity,
        })
    }
}

fn flash(
    manifest: &str,
    configuration: DfuConfiguration,
) -> (Result<FlashReport, Error>, DfuSimulator) {
    let manifest = Manifest::from_toml(manifest).unwrap();
    let simulator = DfuSimulator::new(configuration);
    let world = Rc::new(RefCell::new(World {
        function: Function::new(simulator.clone()),
        simulator: simulator.clone(),
        endpoint: Fake::default(),
        generation: 0,
        rebuild: false,
    }));
    let device = Bridge {
        world: Rc::clone(&world),
        generation: 0,
        identity: simulator.device().identity(),
    };
    let mut provider = Provider { world };
    let mut files = BTreeMap::new();
    files.insert("layout.toml".to_string(), LAYOUT.as_bytes().to_vec());
    files.insert("application.bin".to_string(), application());
    let mut source = MemorySource { files };
    let result = pollster::block_on(flash_usb(
        &manifest,
        device,
        &mut provider,
        Hooks {
            source: &mut source,
            verifier: &mut (),
            progress: &mut (),
        },
        &FlashOptions::default(),
    ));
    (result, simulator)
}

#[test]
fn an_stm32_in_the_dfu_mode_is_flashed_and_verified() {
    let (result, simulator) = flash(DFUSE, DfuConfiguration::stm32f411());
    let report = result.unwrap();
    assert!(report.verified);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(&simulator.flash()[..5000], application().as_slice());
    assert!(simulator.flash()[0x4000..].iter().all(|byte| *byte == 0xff));
    assert!(simulator.application_started());
    let operations = simulator.operations();
    assert!(
        operations
            .iter()
            .any(|operation| matches!(operation, Operation::Leave { .. }))
    );
    assert!(!operations.contains(&Operation::MassErase));
    assert!(!operations.contains(&Operation::ReadUnprotect));
}

#[test]
fn an_application_that_detaches_itself_appears_again_in_the_dfu_mode() {
    let (result, simulator) = flash(RUNTIME, DfuConfiguration::stm32f411().in_runtime_mode());
    let report = result.unwrap();
    assert!(report.verified);
    assert_eq!(&simulator.flash()[..5000], application().as_slice());
    let operations = simulator.operations();
    assert!(
        operations
            .iter()
            .any(|operation| matches!(operation, Operation::Detach { .. }))
    );
    // bitWillDetach: the host does not reset the bus.
    assert!(!operations.contains(&Operation::Reset));
}

#[test]
fn an_application_that_needs_a_reset_of_the_bus_gets_one() {
    let configuration = DfuConfiguration::stm32f411()
        .in_runtime_mode()
        .with_attributes(0x03);
    let (result, simulator) = flash(RUNTIME, configuration);
    let report = result.unwrap();
    assert!(report.verified);
    assert_eq!(&simulator.flash()[..5000], application().as_slice());
    let operations = simulator.operations();
    assert!(
        operations
            .iter()
            .any(|operation| matches!(operation, Operation::Detach { .. }))
    );
    assert!(operations.contains(&Operation::Reset));
}

#[test]
fn a_plain_dfu_1_1_device_is_flashed_and_leaves_with_a_reset_of_the_bus() {
    let (result, simulator) = flash(PLAIN, DfuConfiguration::dfu_1_1());
    let report = result.unwrap();
    assert!(report.verified);
    assert_eq!(&simulator.flash()[..5000], application().as_slice());
    assert!(simulator.application_started());
    assert!(simulator.operations().contains(&Operation::Reset));
}
