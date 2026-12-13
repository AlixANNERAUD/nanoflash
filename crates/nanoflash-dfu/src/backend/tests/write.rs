use super::*;
use nanoflash_backend::backend::{ProgressEvent, Region, Stage};
use nanoflash_testing::{Fault, Target};

/// The pages of the STM32F411: 4 of 16 KiB, 1 of 64 KiB and 3 of 128 KiB.
const PAGE: u64 = 0x4000;

struct Events(Vec<ProgressEvent>);

impl Progress for Events {
    fn report(&mut self, event: ProgressEvent) {
        self.0.push(event);
    }
}

fn image(length: usize) -> Vec<u8> {
    (0..length)
        .map(|index| u8::try_from(index % 251).unwrap())
        .collect()
}

/// The requests that change the memory, in order.
fn changes(simulator: &DfuSimulator) -> Vec<Operation> {
    simulator
        .operations()
        .into_iter()
        .filter(|operation| {
            matches!(
                operation,
                Operation::Erase(_)
                    | Operation::SetPointer(_)
                    | Operation::Write { .. }
                    | Operation::MassErase
                    | Operation::ReadUnprotect
                    | Operation::Leave { .. }
            )
        })
        .collect()
}

#[test]
fn writes_an_image_after_it_erases_its_page() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(5000);
    let mut events = Events(Vec::new());
    block_on(backend.write(&[segment("application", 0, &data)], &mut events)).unwrap();
    assert_eq!(&simulator.flash()[..data.len()], data.as_slice());
    assert!(
        simulator.flash()[data.len()..]
            .iter()
            .all(|byte| *byte == 0xFF)
    );
    // One page to erase, one address pointer, two blocks of 2048 bytes, and a new address pointer
    // for the block of 904 bytes: its address is the pointer plus (block - 2) times its length.
    assert_eq!(
        changes(&simulator),
        [
            Operation::Erase(0x0800_0000),
            Operation::SetPointer(0x0800_0000),
            Operation::Write {
                address: 0x0800_0000,
                length: 2048
            },
            Operation::Write {
                address: 0x0800_0800,
                length: 2048
            },
            Operation::SetPointer(0x0800_1000),
            Operation::Write {
                address: 0x0800_1000,
                length: 904
            },
        ]
    );
    let writing: Vec<u64> = events
        .0
        .iter()
        .filter(|event| event.stage == Stage::Writing)
        .map(|event| event.done)
        .collect();
    assert_eq!(writing, [2048, 4096, 5000]);
    let last = events.0.last().unwrap();
    assert_eq!(
        (last.stage, last.done, last.total),
        (Stage::Writing, 5000, 5000)
    );
    let erasing = events
        .0
        .iter()
        .find(|event| event.stage == Stage::Erasing)
        .unwrap();
    assert_eq!(
        (erasing.offset, erasing.done, erasing.total),
        (0, 5000, 5000)
    );
}

#[test]
fn the_progress_of_the_erase_in_a_write_names_the_offset_of_the_image() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    // The image covers two pages of 16 KiB: the events must not name the offset of each page.
    let data = image(usize::try_from(PAGE).unwrap() + 0x100);
    let mut events = Events(Vec::new());
    block_on(backend.write(&[segment("a", 0x4000, &data)], &mut events)).unwrap();
    let erasing: Vec<(u64, u64)> = events
        .0
        .iter()
        .filter(|event| event.stage == Stage::Erasing)
        .map(|event| (event.offset, event.done))
        .collect();
    assert_eq!(erasing, [(0x4000, 0x4000), (0x4000, 0x4100)]);
}

#[test]
fn a_write_that_fails_half_way_does_not_leave_its_pages_blank() {
    // The second block fails: the first one is in the page, and the device holds half an image.
    let configuration = DfuConfiguration::stm32f411().with_fault(Fault::FailAfter {
        target: Target::Write,
        successes: 1,
        status: 0x0A,
    });
    let simulator = DfuSimulator::new(configuration);
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let first = image(5000);
    let segments = [segment("application", 0, &first)];
    assert!(block_on(backend.write(&segments, &mut ())).is_err());
    // A second write in the same session erases the page again, and the flash holds the new image.
    let second: Vec<u8> = image(3000).iter().map(|byte| byte ^ 0x5A).collect();
    let segments = [segment("application", 0, &second)];
    block_on(backend.write(&segments, &mut ())).unwrap();
    block_on(backend.verify(&segments, &mut ())).unwrap();
    let erases = changes(&simulator)
        .into_iter()
        .filter(|operation| matches!(operation, Operation::Erase(_)))
        .count();
    assert_eq!(erases, 2);
}

#[test]
fn writes_and_verifies_images_that_end_with_a_short_block() {
    // 3000 is 2048 and 952 bytes, 5000 is 2048, 2048 and 904, 4097 ends with one byte. The engine
    // works with a device that addresses a block by the length of the request (AN3156) and with
    // one that uses the transfer size.
    for by_transfer_size in [false, true] {
        for length in [3000, 5000, 4097, 2049, 1, 2] {
            let mut configuration = DfuConfiguration::stm32f411();
            if by_transfer_size {
                configuration = configuration.with_fault(Fault::AddressByTransferSize);
            }
            let simulator = DfuSimulator::new(configuration);
            let mut provider = simulator.provider();
            let mut backend = connected(&simulator, &mut provider);
            let data = image(length);
            let segments = [segment("application", 0x4000, &data)];
            block_on(backend.write(&segments, &mut ())).unwrap();
            block_on(backend.verify(&segments, &mut ())).unwrap();
            let flash = simulator.flash();
            assert_eq!(&flash[0x4000..0x4000 + length], data.as_slice(), "{length}");
            assert!(
                flash[0x4000 + length..0x8000]
                    .iter()
                    .all(|byte| *byte == 0xFF)
            );
        }
    }
}

#[test]
fn a_short_block_has_its_own_address_pointer() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(3000);
    block_on(backend.write(&[segment("application", 0, &data)], &mut ())).unwrap();
    assert_eq!(
        changes(&simulator),
        [
            Operation::Erase(0x0800_0000),
            Operation::SetPointer(0x0800_0000),
            Operation::Write {
                address: 0x0800_0000,
                length: 2048
            },
            Operation::SetPointer(0x0800_0800),
            Operation::Write {
                address: 0x0800_0800,
                length: 952
            },
        ]
    );
}

#[test]
fn a_last_byte_goes_in_a_block_of_two() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(2049);
    block_on(backend.write(&[segment("application", 0, &data)], &mut ())).unwrap();
    let writes: Vec<Operation> = changes(&simulator)
        .into_iter()
        .filter(|operation| matches!(operation, Operation::Write { .. }))
        .collect();
    assert_eq!(
        writes,
        [
            Operation::Write {
                address: 0x0800_0000,
                length: 2048
            },
            Operation::Write {
                address: 0x0800_0800,
                length: 2
            },
        ]
    );
    assert_eq!(simulator.flash()[0x800], data[2048]);
    assert_eq!(simulator.flash()[0x801], 0xFF);
}

#[test]
fn erases_every_page_that_an_image_covers_and_only_those() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    // 0x100 bytes into the second page of 16 KiB, and the page of 64 KiB.
    let data = image(usize::try_from(PAGE).unwrap() + 0x100);
    block_on(backend.write(&[segment("a", 0, &data)], &mut ())).unwrap();
    let erased: Vec<Operation> = changes(&simulator)
        .into_iter()
        .filter(|operation| matches!(operation, Operation::Erase(_)))
        .collect();
    assert_eq!(
        erased,
        [Operation::Erase(0x0800_0000), Operation::Erase(0x0800_4000)]
    );
    // An image on the page of 64 KiB leaves the pages before it as they are.
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    block_on(backend.write(&[segment("b", 0x1_0000, &data)], &mut ())).unwrap();
    assert_eq!(changes(&simulator)[0], Operation::Erase(0x0801_0000));
    assert_eq!(
        &simulator.flash()[0x1_0000..0x1_0000 + data.len()],
        data.as_slice()
    );
    assert!(
        simulator.flash()[..0x1_0000]
            .iter()
            .all(|byte| *byte == 0xFF)
    );
}

#[test]
fn a_failure_of_the_device_says_what_the_device_was_doing() {
    for (target, status, expected) in [
        (Target::Erase, 0x04, "errERASE"),
        (Target::SetPointer, 0x08, "errADDRESS"),
        (Target::Write, 0x07, "errVERIFY"),
    ] {
        let simulator = DfuSimulator::new(
            DfuConfiguration::stm32f411().with_fault(Fault::Fail { target, status }),
        );
        let mut provider = simulator.provider();
        let mut backend = connected(&simulator, &mut provider);
        let data = image(100);
        let error = block_on(backend.write(&[segment("a", 0, &data)], &mut ())).unwrap_err();
        let text = message(&error);
        assert!(text.contains(expected), "{error}");
        let what = match target {
            Target::Erase => "erasing the page at 0x08000000",
            Target::SetPointer => "setting the address pointer to 0x08000000",
            _ => "writing block 2 at 0x08000000",
        };
        assert!(text.contains(what), "{error}");
    }
}

#[test]
fn recovers_from_an_error_at_the_next_operation() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411().with_fault(Fault::Fail {
        target: Target::Write,
        status: 0x07,
    }));
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(100);
    assert!(block_on(backend.write(&[segment("a", 0, &data)], &mut ())).is_err());
    // The fault fires once. The device is in dfuERROR: the next write clears it.
    block_on(backend.write(&[segment("a", 0, &data)], &mut ())).unwrap();
    assert_eq!(&simulator.flash()[..data.len()], data.as_slice());
}

#[test]
fn starts_a_new_run_of_blocks_when_the_block_number_ends() {
    // 64 pages of 64 KiB and blocks of 64 bytes: the block number goes from 2 to 65535, which
    // is 65534 blocks, and the image is two blocks longer.
    let mut configuration = flash_configuration(vec![run(64, 0x1_0000, 7)]);
    configuration.transfer_size = 64;
    let simulator = DfuSimulator::new(configuration);
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(65_536 * 64);
    block_on(backend.write(&[segment("big", 0, &data)], &mut ())).unwrap();
    assert!(simulator.flash() == data);
    let pointers: Vec<Operation> = changes(&simulator)
        .into_iter()
        .filter(|operation| matches!(operation, Operation::SetPointer(_)))
        .collect();
    assert_eq!(
        pointers,
        [
            Operation::SetPointer(0x0800_0000),
            Operation::SetPointer(0x0800_0000 + 65_534 * 64)
        ]
    );
}

#[test]
fn writes_a_memory_that_cannot_be_erased_without_an_erase() {
    // One page that the host reads and writes but does not erase: the letter `e`.
    let simulator = with_flash(vec![run(1, 512, 5)]);
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(16);
    block_on(backend.write(&[segment("a", 0, &data)], &mut ())).unwrap();
    assert_eq!(&simulator.flash()[..16], data.as_slice());
    assert!(
        !changes(&simulator)
            .iter()
            .any(|operation| matches!(operation, Operation::Erase(_)))
    );
    let region = Region {
        offset: 0,
        size: 512,
    };
    let error = block_on(backend.erase(region, &mut ())).unwrap_err();
    assert!(message(&error).contains("cannot be erased"), "{error}");
}

#[test]
fn a_plan_that_is_refused_sends_nothing() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(16);
    let error = block_on(backend.write(&[segment("a", 0x100, &data)], &mut ())).unwrap_err();
    assert!(matches!(error, Error::MisalignedImage { .. }), "{error}");
    let region = Region {
        offset: 0,
        size: 0x100,
    };
    let error = block_on(backend.erase(region, &mut ())).unwrap_err();
    assert!(matches!(error, Error::MisalignedErase { .. }), "{error}");
    assert!(changes(&simulator).is_empty());
}

#[test]
fn leaves_the_dfu_mode_at_the_start_of_the_flash() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    block_on(backend.reset_to_application()).unwrap();
    assert_eq!(
        changes(&simulator),
        [
            Operation::SetPointer(0x0800_0000),
            Operation::Leave {
                address: 0x0800_0000
            }
        ]
    );
    assert!(simulator.application_started());
    // The device left: the backend asks for a new connection.
    let error = block_on(backend.erase(
        Region {
            offset: 0,
            size: PAGE,
        },
        &mut (),
    ))
    .unwrap_err();
    assert!(matches!(error, Error::NotConnected { .. }), "{error}");
}

#[test]
fn leaves_a_device_that_answers_before_it_resets() {
    let simulator =
        DfuSimulator::new(DfuConfiguration::stm32f411().with_fault(Fault::AnswerBeforeLeaving));
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    block_on(backend.reset_to_application()).unwrap();
    assert!(simulator.application_started());
}

#[test]
fn an_erase_then_a_write_erases_each_page_once() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(100);
    let all = Region {
        offset: 0,
        size: 0x8_0000,
    };
    block_on(backend.erase(all, &mut ())).unwrap();
    block_on(backend.write(&[segment("a", 0, &data)], &mut ())).unwrap();
    let erases = |simulator: &DfuSimulator| {
        changes(simulator)
            .iter()
            .filter(|operation| matches!(operation, Operation::Erase(_)))
            .count()
    };
    assert_eq!(erases(&simulator), 8);
    // The image dirtied its page: a second write erases it again.
    block_on(backend.write(&[segment("a", 0, &data)], &mut ())).unwrap();
    assert_eq!(erases(&simulator), 9);
}

#[test]
fn writes_two_images_on_two_pages() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(100);
    let segments = [segment("a", 0, &data), segment("b", 0x4000, &data)];
    block_on(backend.write(&segments, &mut ())).unwrap();
    assert_eq!(&simulator.flash()[0x4000..0x4000 + 100], data.as_slice());
}

#[test]
fn a_write_protected_page_is_found_by_the_read_back() {
    // The device takes the erase and the write without an error, and keeps the old bytes.
    let configuration =
        DfuConfiguration::stm32f411().with_fault(Fault::WriteProtected(0x0800_0000));
    let simulator = DfuSimulator::new(configuration);
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(100);
    let segments = [segment("application", 0, &data)];
    block_on(backend.write(&segments, &mut ())).unwrap();
    match block_on(backend.verify(&segments, &mut ())).unwrap_err() {
        Error::ReadBackDiffers { offset, .. } => assert_eq!(offset, 0),
        other => panic!("{other}"),
    }
}

#[test]
fn leaves_a_device_that_a_failed_write_left_in_dfu_error() {
    let configuration = DfuConfiguration::stm32f411().with_fault(Fault::FailAfter {
        target: Target::Write,
        successes: 0,
        status: 0x03,
    });
    let simulator = DfuSimulator::new(configuration);
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(100);
    assert!(block_on(backend.write(&[segment("a", 0, &data)], &mut ())).is_err());
    // The device is in dfuERROR: the backend clears it before it sends the command.
    block_on(backend.reset_to_application()).unwrap();
    assert!(simulator.application_started());
}
