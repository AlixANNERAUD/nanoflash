use super::*;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use nanoflash_backend::backend::{Backend, ProgressEvent};
use nanoflash_testing::{
    PicobootConfiguration, PicobootDevice, PicobootFault, PicobootOperation, PicobootSimulator,
};
use pollster::block_on;

const MIB: u64 = 1024 * 1024;
const READ: u8 = 0x84;

fn connected(simulator: &PicobootSimulator) -> PicobootBackend<PicobootDevice> {
    let mut backend = PicobootBackend::new(simulator.device(), None).unwrap();
    block_on(Backend::connect(&mut backend)).unwrap();
    backend
}

/// A chip of `size` bytes, with `image` at each of `offsets`.
fn chip(size: u64, image: &[u8], offsets: &[usize]) -> PicobootSimulator {
    let configuration = PicobootConfiguration::rp2350().with_flash_size(size as usize);
    let simulator = PicobootSimulator::new(configuration);
    for offset in offsets {
        simulator.load_flash(*offset, image);
    }
    simulator
}

fn image(length: usize) -> Vec<u8> {
    (0..length).map(|index| (index % 251) as u8).collect()
}

#[test]
fn a_chip_that_is_smaller_than_the_plan_is_refused() {
    let simulator = chip(2 * MIB, &image(5000), &[0]);
    let mut backend = connected(&simulator);
    let error = block_on(backend.check_repeat(4 * MIB, Some(4 * MIB), &mut ())).unwrap_err();
    let message = error.to_string();
    assert!(message.contains("a flash of 4096 KiB"), "{message}");
    assert!(message.contains("every 2048 KiB (0x200000)"), "{message}");
    // A plan that ends in the chip is good, whatever the layout says.
    block_on(backend.check_repeat(2 * MIB, Some(4 * MIB), &mut ())).unwrap();
    // Each size below 4 MiB is compared, and the chip has 4 MiB.
    let simulator = chip(4 * MIB, &image(5000), &[0]);
    block_on(connected(&simulator).check_repeat(4 * MIB, None, &mut ())).unwrap();
}

#[test]
fn an_rp2040_board_with_a_smaller_flash_than_the_layout_is_refused() {
    // The Raspberry Pi Pico has 2 MiB, and other boards have 4, 8 or 16 MiB.
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2040());
    simulator.load_flash(0, &image(5000));
    let mut backend = connected(&simulator);
    let error = block_on(backend.check_repeat(16 * MIB, Some(16 * MIB), &mut ())).unwrap_err();
    let message = error.to_string();
    assert!(message.contains("every 2048 KiB (0x200000)"), "{message}");
    block_on(backend.check_repeat(2 * MIB, Some(2 * MIB), &mut ())).unwrap();
}

#[test]
fn a_smaller_chip_with_little_data_is_refused() {
    // The start of the flash is erased, and one sector holds data: the second of the 16 sectors
    // that the check compares for 2 MiB. The check must compare it again for each larger size.
    let simulator = chip(2 * MIB, &image(4096), &[0x2_0000]);
    for end in [4 * MIB, 8 * MIB] {
        let error = block_on(connected(&simulator).check_repeat(end, None, &mut ())).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("every 2048 KiB (0x200000)"), "{message}");
    }
}

#[test]
fn an_erased_flash_and_two_slots_with_one_image_are_not_a_repeat() {
    let simulator = chip(2 * MIB, &[], &[]);
    block_on(connected(&simulator).check_repeat(4 * MIB, None, &mut ())).unwrap();
    // The first MiB and the second one are the same, and the third is erased.
    let slot = image(MIB as usize);
    let simulator = chip(4 * MIB, &slot, &[0, MIB as usize]);
    block_on(connected(&simulator).check_repeat(4 * MIB, None, &mut ())).unwrap();
}

#[test]
fn a_chip_that_does_not_permit_the_read_is_not_checked() {
    struct Messages(Vec<String>);
    impl Progress for Messages {
        fn report(&mut self, _event: ProgressEvent) {}
        fn message(&mut self, text: &str) {
            self.0.push(text.to_string());
        }
    }
    // The read of the version of the boot ROM ends well, then the second read of the flash fails.
    let fault = PicobootFault::FailAfter {
        command: READ,
        successes: 2,
        status: 10,
    };
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350().with_fault(fault));
    let mut backend = connected(&simulator);
    let mut messages = Messages(vec![]);
    block_on(backend.check_repeat(4 * MIB, None, &mut messages)).unwrap();
    assert_eq!(messages.0.len(), 1);
    // The next command claims the exclusive access again.
    block_on(backend.erase(
        super::super::Region {
            offset: 0,
            size: SECTOR,
        },
        &mut (),
    ))
    .unwrap();
    assert_eq!(simulator.exclusive_access(), 1);
    let writes = |operation: &PicobootOperation| {
        matches!(operation, PicobootOperation::Command { id: 0x05, .. })
    };
    assert!(!simulator.operations().iter().any(writes));
}
