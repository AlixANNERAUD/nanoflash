use super::*;
use nanoflash_backend::backend::{ProgressEvent, Stage};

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

/// The blocks that the device received, as `(block, length)`.
fn blocks(simulator: &DfuSimulator) -> Vec<(u16, usize)> {
    simulator
        .operations()
        .into_iter()
        .filter_map(|operation| match operation {
            Operation::Download { block, length } => Some((block, length)),
            _ => None,
        })
        .collect()
}

#[test]
fn downloads_an_image_in_blocks_from_zero() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(200);
    let mut events = Events(Vec::new());
    block_on(backend.write(&[segment("firmware", 0, &data)], &mut events)).unwrap();
    // Blocks of 64 bytes, then an empty block that ends the transfer.
    assert_eq!(
        blocks(&simulator),
        [(0, 64), (1, 64), (2, 64), (3, 8), (4, 0)]
    );
    assert_eq!(&simulator.flash()[..200], data.as_slice());
    // A device that is manifestation tolerant goes back to dfuIDLE.
    assert_eq!(simulator.state(), 2);
    let done: Vec<u64> = events.0.iter().map(|event| event.done).collect();
    assert_eq!(done, [64, 128, 192, 200]);
    assert!(
        events
            .0
            .iter()
            .all(|event| event.stage == Stage::Writing && event.total == 200)
    );
    // The flash was not touched by a DfuSe command: it has none.
    assert!(
        !simulator
            .operations()
            .iter()
            .any(|operation| matches!(operation, Operation::Erase(_)))
    );
}

#[test]
fn leaves_a_tolerant_device_with_a_bus_reset() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(100);
    block_on(backend.write(&[segment("firmware", 0, &data)], &mut ())).unwrap();
    assert!(!simulator.application_started());
    block_on(backend.reset_to_application()).unwrap();
    assert!(simulator.operations().contains(&Operation::Reset));
    assert!(simulator.application_started());
}

#[test]
fn a_device_that_is_not_tolerant_waits_for_the_bus_reset() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1().with_attributes(0x03));
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(100);
    block_on(backend.write(&[segment("firmware", 0, &data)], &mut ())).unwrap();
    // dfuMANIFEST-WAIT-RESET.
    assert_eq!(simulator.state(), 8);
    block_on(backend.reset_to_application()).unwrap();
    assert!(simulator.application_started());
}

#[test]
fn a_device_that_is_silent_after_the_manifestation_gets_a_bus_reset() {
    let simulator = DfuSimulator::new(
        DfuConfiguration::dfu_1_1()
            .with_attributes(0x03)
            .with_fault(Fault::SilentAfterManifestation),
    );
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(100);
    block_on(backend.write(&[segment("firmware", 0, &data)], &mut ())).unwrap();
    assert!(!simulator.operations().contains(&Operation::Reset));
    block_on(backend.reset_to_application()).unwrap();
    assert!(simulator.operations().contains(&Operation::Reset));
    assert!(simulator.application_started());
}

#[test]
fn a_device_that_is_silent_from_the_first_request_in_dfumanifest_gets_a_bus_reset() {
    let simulator = DfuSimulator::new(
        DfuConfiguration::dfu_1_1()
            .with_attributes(0x03)
            .with_fault(Fault::SilentInManifestation),
    );
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(100);
    block_on(backend.write(&[segment("firmware", 0, &data)], &mut ())).unwrap();
    block_on(backend.reset_to_application()).unwrap();
    assert!(simulator.operations().contains(&Operation::Reset));
    assert!(simulator.application_started());
    assert_eq!(&simulator.flash()[..data.len()], data.as_slice());
}

#[test]
fn a_stall_after_the_manifestation_is_an_error_also_with_bit_will_detach() {
    for attributes in [0x03, 0x0b] {
        let simulator = DfuSimulator::new(
            DfuConfiguration::dfu_1_1()
                .with_attributes(attributes)
                .with_fault(Fault::StallAfterManifestation),
        );
        let mut provider = simulator.provider();
        let mut backend = connected(&simulator, &mut provider);
        let data = image(100);
        let error = block_on(backend.write(&[segment("firmware", 0, &data)], &mut ())).unwrap_err();
        assert!(matches!(error, Error::Transport { .. }), "{error}");
    }
}

#[test]
fn a_device_that_detaches_itself_needs_no_bus_reset() {
    // `bitWillDetach`, not tolerant: the device leaves the bus when the manifestation ends, and
    // the last status request fails.
    let simulator = DfuSimulator::new(
        DfuConfiguration::dfu_1_1()
            .with_attributes(0x0b)
            .with_fault(Fault::LeaveDuringManifestation),
    );
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(100);
    block_on(backend.write(&[segment("firmware", 0, &data)], &mut ())).unwrap();
    block_on(backend.reset_to_application()).unwrap();
    assert!(!simulator.operations().contains(&Operation::Reset));
}

#[test]
fn a_tolerant_device_that_leaves_during_the_manifestation_is_an_error() {
    let simulator =
        DfuSimulator::new(DfuConfiguration::dfu_1_1().with_fault(Fault::LeaveDuringManifestation));
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(100);
    let error = block_on(backend.write(&[segment("firmware", 0, &data)], &mut ())).unwrap_err();
    assert!(matches!(error, Error::Transport { .. }), "{error}");
}

#[test]
fn a_host_that_cannot_reset_the_bus_asks_to_unplug_the_board() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1().without_reset());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(100);
    block_on(backend.write(&[segment("firmware", 0, &data)], &mut ())).unwrap();
    let error = block_on(backend.reset_to_application()).unwrap_err();
    assert!(message(&error).contains("unplug the board"), "{error}");
}

#[test]
fn a_stall_and_a_busy_device_end_the_download() {
    let simulator =
        DfuSimulator::new(DfuConfiguration::dfu_1_1().with_fault(Fault::Stall { request: 1 }));
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(100);
    let error = block_on(backend.write(&[segment("firmware", 0, &data)], &mut ())).unwrap_err();
    assert!(message(&error).contains("DFU_DNLOAD"), "{error}");
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1().with_fault(Fault::StayBusy));
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let error = block_on(backend.write(&[segment("firmware", 0, &data)], &mut ())).unwrap_err();
    assert!(message(&error).contains("stayed busy"), "{error}");
    assert!(simulator.elapsed().as_secs() <= 3);
}

#[test]
fn an_image_of_more_than_65536_blocks_is_refused() {
    let mut configuration = DfuConfiguration::dfu_1_1().with_transfer_size(1);
    configuration.flash_size = 100_000;
    let simulator = DfuSimulator::new(configuration);
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(70_000);
    let error = block_on(backend.write(&[segment("firmware", 0, &data)], &mut ())).unwrap_err();
    assert!(
        message(&error).contains("more than 65536 blocks"),
        "{error}"
    );
    assert_eq!(blocks(&simulator).len(), 65_536);
}

#[test]
fn an_empty_list_of_images_sends_nothing() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    block_on(backend.write(&[], &mut ())).unwrap();
    assert!(blocks(&simulator).is_empty());
}
