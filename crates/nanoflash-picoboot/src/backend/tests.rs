use super::*;
use alloc::string::String;
use alloc::vec::Vec;
use nanoflash_backend::backend::ProgressEvent;
use nanoflash_testing::{
    PicobootConfiguration, PicobootDevice, PicobootFault, PicobootOperation, PicobootSimulator,
};
use pollster::block_on;

const READ: u8 = 0x84;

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
fn an_rp2040_a_device_without_picoboot_and_a_reset_are_refused() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2040());
    let reset = PicobootBackend::new(simulator.device(), Some(ResetSequence::Touch1200));
    assert!(matches!(reset.err(), Some(Error::UnsupportedReset { .. })));
    let mut backend = PicobootBackend::new(simulator.device(), None).unwrap();
    let error = block_on(backend.connect(&mut ())).unwrap_err();
    assert!(
        error.to_string().contains("RP2040 (boot ROM 1.3)"),
        "{error}"
    );
    // The error names the BOOTSEL drive, so the drive must take files.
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
