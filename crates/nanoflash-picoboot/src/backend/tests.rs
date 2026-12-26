use super::*;
use alloc::string::String;
use alloc::vec::Vec;
use nanoflash_backend::backend::ProgressEvent;
use nanoflash_layout::transport::{ControlRequest, Duration, TransportError, UsbIdentity};
use nanoflash_testing::{
    PicobootConfiguration, PicobootDevice, PicobootFault, PicobootOperation, PicobootSimulator,
};
use pollster::block_on;

const EXCLUSIVE_ACCESS: u8 = 0x01;
const EXIT_XIP: u8 = 0x06;
const READ: u8 = 0x84;
const GET_INFO: u8 = 0x8b;

fn connect(simulator: &PicobootSimulator) -> Result<PicobootBackend<PicobootDevice>, Error> {
    let mut backend = PicobootBackend::new(simulator.device(), None)?;
    block_on(backend.connect(&mut ()))?;
    Ok(backend)
}

#[test]
fn connect_finds_the_interface_and_tells_the_chip() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350().with_rom_version(2, 4));
    let mut backend = PicobootBackend::new(simulator.device(), None).unwrap();
    let mut messages = Vec::new();
    let mut progress = Messages(&mut messages);
    let chip = block_on(backend.connect(&mut progress)).unwrap();
    assert_eq!(chip.protocol, Protocol::Picoboot);
    assert_eq!(chip.chip, "rp2350");
    assert_eq!(chip.flash_size, None);
    assert_eq!(chip.usb.unwrap().product, 0x000f);
    assert_eq!(
        messages,
        [
            "found an RP2350A, revision A4, chip identifier 0x5aa5c3d200040927; the boot ROM does not tell the size of the flash"
        ]
    );
    assert_eq!(simulator.exclusive_access(), 1);
    block_on(backend.release()).unwrap();
    assert_eq!(simulator.exclusive_access(), 0);
    // The boot ROM of the A2 does not tell the package (erratum RP2350-E23).
    let a2 = PicobootSimulator::new(PicobootConfiguration::rp2350());
    block_on(
        PicobootBackend::new(a2.device(), None)
            .unwrap()
            .connect(&mut Messages(&mut messages)),
    )
    .unwrap();
    assert!(messages[1].starts_with("found an RP2350, revision A2, chip identifier"));
    assert!(simulator.operations().contains(&PicobootOperation::Select {
        interface: 1,
        alternate: 0
    }));
}

struct Messages<'a>(&'a mut Vec<String>);

impl Progress for Messages<'_> {
    fn report(&mut self, _event: ProgressEvent) {}
    fn message(&mut self, text: &str) {
        self.0.push(text.to_string());
    }
}

#[test]
fn connect_tells_an_rp2040_by_the_version_of_its_boot_rom() {
    let mut messages = Vec::new();
    for (minor, revision) in [(1, "revision B0"), (3, "revision B2"), (9, "boot ROM 1.9")] {
        let configuration = PicobootConfiguration::rp2040().with_rom_version(1, minor);
        let simulator = PicobootSimulator::new(configuration);
        let mut backend = PicobootBackend::new(simulator.device(), None).unwrap();
        let chip = block_on(backend.connect(&mut Messages(&mut messages))).unwrap();
        assert_eq!(chip.chip, "rp2040");
        assert_eq!(chip.flash_size, None);
        assert_eq!(chip.writable_to, Some(CHIP_SELECT));
        assert_eq!(
            messages.pop().unwrap(),
            alloc::format!(
                "found an RP2040, {revision}; the boot ROM does not tell the size of the flash"
            )
        );
        // The boot ROM has no `GET_INFO`.
        assert_eq!(commands(&simulator), [EXIT_XIP, READ, EXCLUSIVE_ACCESS]);
        assert!(!simulator.drive_is_writable());
        block_on(backend.release()).unwrap();
        assert!(simulator.drive_is_writable());
    }
}

#[test]
fn an_unknown_boot_rom_a_device_without_picoboot_and_a_reset_are_refused() {
    let configuration = PicobootConfiguration::rp2350().with_rom_version(3, 0);
    let simulator = PicobootSimulator::new(configuration);
    let reset = PicobootBackend::new(simulator.device(), Some(ResetSequence::Touch1200));
    assert!(matches!(reset.err(), Some(Error::UnsupportedReset { .. })));
    let mut backend = PicobootBackend::new(simulator.device(), None).unwrap();
    let error = block_on(backend.connect(&mut ())).unwrap_err();
    assert!(error.to_string().contains("[4d, 75, 03, 00]"), "{error}");
    // A device that is refused keeps its drive.
    assert!(simulator.drive_is_writable());
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350().without_picoboot());
    let mut backend = PicobootBackend::new(simulator.device(), None).unwrap();
    let error = block_on(backend.connect(&mut ())).unwrap_err();
    assert!(
        error.to_string().contains("no PICOBOOT interface"),
        "{error}"
    );
}

#[test]
fn a_status_error_names_the_command_and_its_status() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350().with_fault(
        PicobootFault::Fail {
            command: READ,
            status: 4,
        },
    ));
    let error = connect(&simulator).err().unwrap();
    assert_eq!(
        error.to_string(),
        "the PICOBOOT command READ at 0x00000010 (4 bytes) failed with the status 4, PICOBOOT_INVALID_ADDRESS"
    );
    assert!(
        simulator
            .operations()
            .contains(&PicobootOperation::InterfaceReset)
    );
}

/// The identifiers of the commands that the device took.
fn commands(simulator: &PicobootSimulator) -> Vec<u8> {
    let operations = simulator.operations().into_iter();
    operations
        .filter_map(|operation| match operation {
            PicobootOperation::Command { id, .. } => Some(id),
            _ => None,
        })
        .collect()
}

#[test]
fn a_command_that_does_not_end_or_sends_too_little_is_tried_again() {
    let simulator = PicobootSimulator::new(
        PicobootConfiguration::rp2350()
            .with_fault(PicobootFault::NoAcknowledgement {
                command: EXCLUSIVE_ACCESS,
            })
            .with_fault(PicobootFault::ShortData { command: GET_INFO }),
    );
    connect(&simulator).unwrap();
    assert_eq!(simulator.exclusive_access(), 1);
    // The first command after each reset sends `EXIT_XIP`, and claims the exclusive access again
    // when the engine had it.
    assert_eq!(
        commands(&simulator),
        [
            EXIT_XIP,
            READ,
            EXCLUSIVE_ACCESS,
            EXIT_XIP,
            EXCLUSIVE_ACCESS,
            GET_INFO,
            EXIT_XIP,
            EXCLUSIVE_ACCESS,
            GET_INFO,
        ]
    );
}

#[test]
fn a_command_that_never_ends_fails_after_three_tries_and_leaves_the_drive_writable() {
    let mut configuration = PicobootConfiguration::rp2350();
    for _ in 0..3 {
        configuration =
            configuration.with_fault(PicobootFault::NoAcknowledgement { command: GET_INFO });
    }
    let simulator = PicobootSimulator::new(configuration);
    let error = connect(&simulator).err().unwrap();
    assert!(
        error
            .to_string()
            .starts_with("the PICOBOOT command GET_INFO did not end after 3 tries"),
        "{error}"
    );
    assert!(simulator.drive_is_writable());
}

/// A device of a browser: a transfer that failed stays on its endpoint.
struct BrowserDevice {
    inner: PicobootDevice,
    pending: bool,
}

impl UsbDevice for BrowserDevice {
    async fn control_in(
        &mut self,
        request: ControlRequest,
        buffer: &mut [u8],
        timeout: Duration,
    ) -> Result<usize, TransportError> {
        self.inner.control_in(request, buffer, timeout).await
    }

    async fn control_out(
        &mut self,
        request: ControlRequest,
        data: &[u8],
        timeout: Duration,
    ) -> Result<(), TransportError> {
        self.inner.control_out(request, data, timeout).await
    }

    async fn select_interface(&mut self, interface: u8, other: u8) -> Result<(), TransportError> {
        self.inner.select_interface(interface, other).await
    }

    async fn reset(&mut self) -> Result<(), TransportError> {
        self.inner.reset().await
    }

    async fn sleep(&mut self, duration: Duration) {
        self.inner.sleep(duration).await;
    }

    fn identity(&self) -> UsbIdentity {
        self.inner.identity()
    }

    async fn bulk_out(
        &mut self,
        endpoint: u8,
        data: &[u8],
        timeout: Duration,
    ) -> Result<(), TransportError> {
        self.inner.bulk_out(endpoint, data, timeout).await
    }

    async fn bulk_in(
        &mut self,
        endpoint: u8,
        buffer: &mut [u8],
        timeout: Duration,
    ) -> Result<usize, TransportError> {
        let result = self.inner.bulk_in(endpoint, buffer, timeout).await;
        self.pending |= result.is_err();
        result
    }

    async fn clear_halt(&mut self, endpoint: u8) -> Result<(), TransportError> {
        self.inner.clear_halt(endpoint).await
    }

    fn has_pending_transfer(&self) -> bool {
        self.pending
    }
}

#[test]
fn a_transfer_that_the_host_cannot_cancel_is_not_tried_again() {
    let configuration =
        PicobootConfiguration::rp2350().with_fault(PicobootFault::NoAcknowledgement {
            command: EXCLUSIVE_ACCESS,
        });
    let simulator = PicobootSimulator::new(configuration);
    let device = BrowserDevice {
        inner: simulator.device(),
        pending: false,
    };
    let mut backend = PicobootBackend::new(device, None).unwrap();
    let error = block_on(backend.connect(&mut ())).unwrap_err();
    assert!(matches!(error, Error::Transport { .. }), "{error:?}");
    assert_eq!(commands(&simulator), [EXIT_XIP, READ, EXCLUSIVE_ACCESS]);
    assert!(simulator.drive_is_writable());
}
