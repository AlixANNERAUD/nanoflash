use super::*;
use crate::backend::PicobootBackend;
use alloc::vec;
use nanoflash_backend::backend::Backend;
use nanoflash_testing::{
    PicobootConfiguration, PicobootDevice, PicobootFault, PicobootOperation, PicobootSimulator,
};
use pollster::block_on;

const FLASH_ERASE: u8 = 0x03;
const REBOOT: u8 = 0x02;
const REBOOT2: u8 = 0x0a;
const READ: u8 = 0x84;
const WRITE: u8 = 0x05;

fn connected(simulator: &PicobootSimulator) -> PicobootBackend<PicobootDevice> {
    let mut backend = PicobootBackend::new(simulator.device(), None).unwrap();
    block_on(Backend::connect(&mut backend)).unwrap();
    backend
}

fn segment<'a>(label: &'a str, offset: u64, data: &'a [u8]) -> Segment<'a> {
    Segment {
        label,
        offset,
        data,
    }
}

fn image(length: usize) -> Vec<u8> {
    (0..length).map(|index| (index % 251) as u8).collect()
}

#[test]
fn a_write_erases_its_sectors_and_reads_back() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    simulator.load_flash(0, &vec![0u8; 0x3000]);
    let mut backend = connected(&simulator);
    let first = image(5000);
    let second = image(10);
    let segments = [
        segment("application", 0, &first),
        segment("data", 0x2000, &second),
    ];
    block_on(backend.write(&segments, &mut ())).unwrap();
    block_on(backend.verify(&segments, &mut ())).unwrap();
    let flash = simulator.flash();
    assert_eq!(&flash[..5000], &first[..]);
    // The rest of the last page and of the sector is erased.
    assert!(flash[5000..0x2000].iter().all(|byte| *byte == 0xff));
    assert_eq!(&flash[0x2000..0x200a], &second[..]);
    assert!(flash[0x200a..0x3000].iter().all(|byte| *byte == 0xff));
    let erases: Vec<_> = simulator
        .operations()
        .into_iter()
        .filter(|operation| {
            matches!(
                operation,
                PicobootOperation::Command {
                    id: FLASH_ERASE,
                    ..
                }
            )
        })
        .collect();
    assert_eq!(erases.len(), 2);
}

#[test]
fn a_write_reports_the_erase_of_its_sectors_and_its_pages() {
    #[derive(Default)]
    struct Events(Vec<(Stage, u64, u64)>);
    impl Progress for Events {
        fn report(&mut self, event: ProgressEvent) {
            self.0.push((event.stage, event.done, event.total));
        }
    }
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    let mut backend = connected(&simulator);
    let data = image(5000);
    let mut events = Events::default();
    block_on(backend.write(&[segment("application", 0, &data)], &mut events)).unwrap();
    assert_eq!(
        events.0,
        [
            (Stage::Erasing, 0x2000, 0x2000),
            (Stage::Writing, 4096, 5000),
            (Stage::Writing, 5000, 5000),
        ]
    );
}

#[test]
fn verify_names_the_first_byte_that_differs() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    let mut backend = connected(&simulator);
    let data = image(300);
    block_on(backend.write(&[segment("application", 0x1000, &data)], &mut ())).unwrap();
    simulator.load_flash(0x1000 + 257, &[0x00]);
    let error =
        block_on(backend.verify(&[segment("application", 0x1000, &data)], &mut ())).unwrap_err();
    assert_eq!(
        error,
        Error::ReadBackDiffers {
            label: "application".into(),
            offset: 0x1101,
            expected: data[257],
            actual: 0,
        }
    );
}

#[test]
fn a_read_starts_on_a_page_and_hands_over_the_region_only() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    let data = image(0x3000);
    simulator.load_flash(0, &data);
    let mut backend = connected(&simulator);
    let mut read = Vec::new();
    let mut sink = |offset: u64, chunk: &[u8]| -> Result<(), String> {
        assert_eq!(offset, 0x110 + read.len() as u64);
        read.extend_from_slice(chunk);
        Ok(())
    };
    let region = Region {
        offset: 0x110,
        size: 0x2000,
    };
    block_on(backend.read(region, &mut sink, &mut ())).unwrap();
    assert_eq!(&read[..], &data[0x110..0x2110]);
}

#[test]
fn erase_checks_the_sectors_and_the_end_of_the_flash() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    simulator.load_flash(0, &[0u8; 0x2000]);
    let mut backend = connected(&simulator);
    let region = Region {
        offset: 0x1000,
        size: 0x1000,
    };
    block_on(backend.erase(region, &mut ())).unwrap();
    assert!(simulator.flash()[..0x1000].iter().all(|byte| *byte == 0));
    assert!(
        simulator.flash()[0x1000..0x2000]
            .iter()
            .all(|byte| *byte == 0xff)
    );
    let misaligned = Region {
        offset: 0x800,
        size: 0x1000,
    };
    let error = block_on(backend.erase(misaligned, &mut ())).unwrap_err();
    assert!(error.to_string().contains("multiple of 0x1000"), "{error}");
    let beyond = Region {
        offset: CHIP_SELECT,
        size: 0x1000,
    };
    assert!(block_on(backend.erase(beyond, &mut ())).is_err());
}

#[test]
fn check_plan_refuses_images_that_share_a_sector() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    let backend = connected(&simulator);
    let data = [0u8; 16];
    let error = backend
        .check_plan(
            None,
            &[],
            &[segment("a", 0x1000, &data), segment("b", 0x1800, &data)],
        )
        .unwrap_err();
    assert!(error.to_string().contains("multiple of 0x1000"), "{error}");
    let long = [0u8; 0x1001];
    let error = backend
        .check_plan(
            None,
            &[],
            &[segment("b", 0x2000, &data), segment("a", 0x1000, &long)],
        )
        .unwrap_err();
    assert!(
        error.to_string().contains("share the sector at 0x2000"),
        "{error}"
    );
}

#[test]
fn reset_to_application_starts_it_and_the_device_leaves() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    let mut backend = connected(&simulator);
    block_on(Backend::reset_to_application(&mut backend)).unwrap();
    assert!(simulator.application_started());
    assert!(
        simulator
            .operations()
            .contains(&PicobootOperation::Command {
                id: 0x0a,
                arguments: [0, 500, 0xffff_ffff, 0],
                transfer: 0
            })
    );
    let simulator = PicobootSimulator::new(
        PicobootConfiguration::rp2350().with_fault(PicobootFault::LeaveBeforeAcknowledgement),
    );
    let mut backend = connected(&simulator);
    block_on(Backend::reset_to_application(&mut backend)).unwrap();
    assert!(simulator.application_started());
}

#[test]
fn an_rp2040_is_written_checked_and_started_with_reboot() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2040());
    simulator.load_flash(0, &vec![0u8; 0x3000]);
    let mut backend = connected(&simulator);
    let data = image(5000);
    let segments = [segment("application", 0, &data)];
    block_on(backend.write(&segments, &mut ())).unwrap();
    block_on(backend.verify(&segments, &mut ())).unwrap();
    let flash = simulator.flash();
    assert_eq!(flash[..5000], data[..]);
    assert!(flash[5000..0x2000].iter().all(|byte| *byte == 0xff));
    assert!(flash[0x2000..0x3000].iter().all(|byte| *byte == 0));
    block_on(backend.reset_to_application()).unwrap();
    assert!(simulator.application_started());
    // The same restart after a write and without one: `dPC` 0 and `dSP` 0, then the delay.
    let restart = PicobootOperation::Command {
        id: REBOOT,
        arguments: [0, 0, 500, 0],
        transfer: 0,
    };
    assert_eq!(simulator.operations().last(), Some(&restart));
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2040());
    block_on(connected(&simulator).reset_to_application()).unwrap();
    assert_eq!(simulator.operations().last(), Some(&restart));
}

#[test]
fn an_erase_that_an_rp2040_refuses_without_telling_it_is_an_error() {
    // The second erase of 64 KiB does nothing, and the boot ROM says that it is good.
    let fault = PicobootFault::FailAfter {
        command: FLASH_ERASE,
        successes: 1,
        status: 8,
    };
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2040().with_fault(fault));
    simulator.load_flash(0, &vec![0xff; 0x1_1004]);
    simulator.load_flash(0x1_1004, &[0x55; 16]);
    let mut backend = connected(&simulator);
    let region = Region {
        offset: 0,
        size: 0x2_0000,
    };
    let error = block_on(backend.erase(region, &mut ())).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device);
    assert!(
        error
            .to_string()
            .starts_with("the flash is not erased at 0x11004"),
        "{error}"
    );
}

#[test]
fn an_rp2040_has_16_mib_of_flash_addresses() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2040());
    let mut backend = connected(&simulator);
    // The boot ROM takes this address, but the erase command of the chip has 24 bits of address.
    let beyond = Region {
        offset: CHIP_SELECT,
        size: SECTOR,
    };
    let error = block_on(backend.erase(beyond, &mut ())).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Input);
    assert!(error.to_string().contains("passes 0x1000000"), "{error}");
}

#[test]
fn an_erase_that_an_rp2040_interrupts_is_done_again() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2040().with_fault(
        PicobootFault::Interrupted {
            command: FLASH_ERASE,
        },
    ));
    simulator.load_flash(0, &[0; 0x2000]);
    let mut backend = connected(&simulator);
    let data = image(5000);
    let segments = [segment("application", 0, &data)];
    block_on(backend.write(&segments, &mut ())).unwrap();
    block_on(backend.verify(&segments, &mut ())).unwrap();
    assert_eq!(simulator.exclusive_access(), 1);
}

/// The arguments of the last command.
fn last_arguments(simulator: &PicobootSimulator) -> [u32; 4] {
    let operations = simulator.operations().into_iter().rev();
    operations
        .filter_map(|operation| match operation {
            PicobootOperation::Command { arguments, .. } => Some(arguments),
            _ => None,
        })
        .next()
        .unwrap()
}

#[test]
fn an_update_starts_with_the_lowest_address_that_the_session_wrote() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    let mut backend = connected(&simulator);
    let data = image(16);
    for offset in [0x2000, 0x1000, 0x3000] {
        block_on(backend.write(&[segment("a", offset, &data)], &mut ())).unwrap();
    }
    block_on(backend.verify(&[segment("a", 0x2000, &data)], &mut ())).unwrap();
    block_on(backend.reset_to_application()).unwrap();
    assert_eq!(last_arguments(&simulator), [4, 500, 0x1000_1000, 0]);
    assert!(simulator.application_started());
    // An image that the check refuses is not an update.
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    let mut backend = connected(&simulator);
    block_on(backend.write(&[segment("a", 0, &data)], &mut ())).unwrap();
    block_on(backend.verify(&[segment("a", 0, &[1; 16])], &mut ())).unwrap_err();
    block_on(backend.reset_to_application()).unwrap();
    assert_eq!(last_arguments(&simulator), [0, 500, 0xffff_ffff, 0]);
}

#[test]
fn a_device_that_does_not_leave_did_not_start_the_application() {
    let simulator = PicobootSimulator::new(
        PicobootConfiguration::rp2350()
            .with_fault(PicobootFault::NoAcknowledgement { command: REBOOT2 }),
    );
    let mut backend = connected(&simulator);
    let error = block_on(backend.reset_to_application()).unwrap_err();
    assert!(matches!(error, Error::Transport { .. }), "{error:?}");
    assert!(!simulator.application_started());
    // The reset of the interface released the BOOTSEL drive.
    assert!(simulator.drive_is_writable());
}

#[test]
fn a_status_error_names_the_command_and_its_address() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350().with_fault(
        PicobootFault::Fail {
            command: WRITE,
            status: 10,
        },
    ));
    let mut backend = connected(&simulator);
    let error =
        block_on(backend.write(&[segment("application", 0x4000, &[1; 16])], &mut ())).unwrap_err();
    assert_eq!(
        error.to_string(),
        "the PICOBOOT command WRITE at 0x10004000 (256 bytes) failed with the status 10, PICOBOOT_NOT_PERMITTED: the address is after the end of the flash that FLASH_DEVINFO in the OTP gives (16 MiB by default), or the partition table of the chip, its OTP or its secure boot does not permit the access"
    );
    assert!(
        simulator
            .operations()
            .contains(&PicobootOperation::InterfaceReset)
    );
}

#[test]
fn an_interrupted_erase_write_and_read_are_done_again() {
    let fault = |command| PicobootFault::Interrupted { command };
    let simulator = PicobootSimulator::new(
        PicobootConfiguration::rp2350()
            .with_fault(fault(FLASH_ERASE))
            .with_fault(fault(WRITE)),
    );
    simulator.load_flash(0, &[0; 0x2000]);
    let mut backend = connected(&simulator);
    let data = image(5000);
    let segments = [segment("application", 0, &data)];
    block_on(backend.write(&segments, &mut ())).unwrap();
    // The reset of the interface aborts the flash: without `EXIT_XIP` before each new try, the
    // boot ROM reports success and changes nothing.
    assert_eq!(simulator.flash()[..5000], data[..]);
    assert!(
        simulator.flash()[5000..0x2000]
            .iter()
            .all(|byte| *byte == 0xff)
    );
    assert_eq!(simulator.exclusive_access(), 1);
    let simulator = PicobootSimulator::new(
        PicobootConfiguration::rp2350()
            .with_fault(PicobootFault::ShortData { command: READ })
            .with_fault(PicobootFault::ShortData { command: READ }),
    );
    simulator.load_flash(0, &data);
    let mut backend = connected(&simulator);
    // The first short read is the version of the boot ROM.
    block_on(backend.verify(&segments, &mut ())).unwrap();
}

#[test]
fn the_flash_after_the_limit_of_the_boot_rom_is_refused() {
    let configuration = PicobootConfiguration::rp2350();
    let simulator = PicobootSimulator::new(configuration.clone());
    let mut backend = PicobootBackend::new(simulator.device(), None).unwrap();
    let chip = block_on(Backend::connect(&mut backend)).unwrap();
    assert_eq!(chip.writable_to, Some(CHIP_SELECT));
    let segments = [segment("data", CHIP_SELECT - SECTOR, &[1; 0x1001])];
    let error = backend.check_plan(None, &[], &segments).unwrap_err();
    assert!(error.to_string().contains("passes 0x1000000"), "{error}");
    // 8 MiB on the first chip select, then 16 MiB on both.
    for (information, limit) in [(0x0b00, CHIP_SELECT / 2), (0xcc00, MAXIMUM_FLASH)] {
        let simulator = PicobootSimulator::new(
            configuration
                .clone()
                .with_flash_device_information(information),
        );
        let mut backend = PicobootBackend::new(simulator.device(), None).unwrap();
        let chip = block_on(Backend::connect(&mut backend)).unwrap();
        assert_eq!(chip.writable_to, Some(limit));
    }
}

#[test]
fn a_device_that_leaves_in_the_middle_of_a_write_is_an_error() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350().with_fault(
        PicobootFault::LeaveAfter {
            command: WRITE,
            successes: 1,
        },
    ));
    let mut backend = connected(&simulator);
    let data = image(0x3000);
    let error = block_on(backend.write(&[segment("application", 0, &data)], &mut ())).unwrap_err();
    assert_eq!(error, Error::from(TransportError::Disconnected));
    assert!(!simulator.application_started());
}

#[test]
fn a_command_that_never_ends_fails_after_three_tries() {
    let mut configuration = PicobootConfiguration::rp2350();
    for _ in 0..3 {
        configuration = configuration.with_fault(PicobootFault::NoAcknowledgement {
            command: FLASH_ERASE,
        });
    }
    let simulator = PicobootSimulator::new(configuration);
    let mut backend = connected(&simulator);
    let region = Region {
        offset: 0,
        size: 0x1000,
    };
    let error = block_on(backend.erase(region, &mut ())).unwrap_err();
    assert!(
        error.to_string().starts_with(
            "the PICOBOOT command FLASH_ERASE at 0x10000000 (4096 bytes) did not end after 3 tries"
        ),
        "{error}"
    );
}

#[test]
fn commands_before_connect_are_refused() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    let mut backend = PicobootBackend::new(simulator.device(), None).unwrap();
    let error = block_on(Backend::reset_to_application(&mut backend)).unwrap_err();
    assert!(matches!(error, Error::NotConnected { .. }));
    let region = Region {
        offset: 0,
        size: 0x1000,
    };
    assert!(block_on(backend.erase(region, &mut ())).is_err());
}
