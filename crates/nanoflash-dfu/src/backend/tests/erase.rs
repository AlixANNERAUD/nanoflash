use super::*;
use nanoflash_backend::backend::{ProgressEvent, Region, Stage};
use nanoflash_testing::{Fault, Target};

struct Events(Vec<ProgressEvent>);

impl Progress for Events {
    fn report(&mut self, event: ProgressEvent) {
        self.0.push(event);
    }
}

/// The addresses of the pages that the device erased, in order.
fn erased(simulator: &DfuSimulator) -> Vec<u32> {
    simulator
        .operations()
        .into_iter()
        .filter_map(|operation| match operation {
            Operation::Erase(address) => Some(address),
            _ => None,
        })
        .collect()
}

#[test]
fn erases_the_pages_of_a_region_one_by_one() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    // The third and the fourth page of 16 KiB, the page of 64 KiB and the first page of 128 KiB.
    let region = Region {
        offset: 0x8000,
        size: 0x8000 + 0x1_0000 + 0x2_0000,
    };
    let mut events = Events(Vec::new());
    block_on(backend.erase(region, &mut events)).unwrap();
    assert_eq!(
        erased(&simulator),
        [0x0800_8000, 0x0800_C000, 0x0801_0000, 0x0802_0000]
    );
    // The command that erases the whole memory is never sent.
    assert!(!simulator.operations().contains(&Operation::MassErase));
    let done: Vec<u64> = events.0.iter().map(|event| event.done).collect();
    assert_eq!(done, [0x4000, 0x8000, 0x1_8000, 0x3_8000]);
    assert!(
        events
            .0
            .iter()
            .all(|event| event.stage == Stage::Erasing && event.total == 0x3_8000)
    );
    // The offset is the one of the region in every event.
    assert!(events.0.iter().all(|event| event.offset == 0x8000));
    // The pages that were erased hold 0xFF, and the device did not touch the others.
    assert!(simulator.flash().iter().all(|byte| *byte == 0xFF));
}

#[test]
fn does_not_erase_a_page_twice() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let region = Region {
        offset: 0,
        size: 0x8000,
    };
    block_on(backend.erase(region, &mut ())).unwrap();
    block_on(backend.erase(region, &mut ())).unwrap();
    assert_eq!(erased(&simulator), [0x0800_0000, 0x0800_4000]);
    // A larger region erases the pages that the session did not erase yet.
    let region = Region {
        offset: 0,
        size: 0xC000,
    };
    block_on(backend.erase(region, &mut ())).unwrap();
    assert_eq!(erased(&simulator), [0x0800_0000, 0x0800_4000, 0x0800_8000]);
}

#[test]
fn the_whole_flash_is_erased_page_by_page() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let region = Region {
        offset: 0,
        size: 0x8_0000,
    };
    block_on(backend.erase(region, &mut ())).unwrap();
    assert_eq!(erased(&simulator).len(), 8);
    assert!(!simulator.operations().contains(&Operation::MassErase));
}

#[test]
fn a_failure_of_the_device_says_what_the_device_was_doing() {
    for (target, status, expected, what) in [
        (
            Target::Erase,
            0x04,
            "errERASE",
            "erasing the page at 0x08000000",
        ),
        (
            Target::Erase,
            0x07,
            "errVERIFY",
            "erasing the page at 0x08000000",
        ),
    ] {
        let simulator = DfuSimulator::new(
            DfuConfiguration::stm32f411().with_fault(Fault::Fail { target, status }),
        );
        let mut provider = simulator.provider();
        let mut backend = connected(&simulator, &mut provider);
        let region = Region {
            offset: 0,
            size: 0x4000,
        };
        let error = block_on(backend.erase(region, &mut ())).unwrap_err();
        assert!(message(&error).contains(expected), "{error}");
        assert!(message(&error).contains(what), "{error}");
        // The fault fires once: the device is in dfuERROR, and the next erase clears it.
        block_on(backend.erase(region, &mut ())).unwrap();
    }
}

#[test]
fn a_read_protected_device_says_so() {
    let simulator =
        DfuSimulator::new(DfuConfiguration::stm32f411().with_fault(Fault::ReadProtected));
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let region = Region {
        offset: 0,
        size: 0x4000,
    };
    let error = block_on(backend.erase(region, &mut ())).unwrap_err();
    assert!(message(&error).contains("errVENDOR"), "{error}");
    // The backend never sends the command that removes the protection and erases the memory.
    assert!(!simulator.operations().contains(&Operation::ReadUnprotect));
}

#[test]
fn a_stall_is_a_transport_error() {
    let simulator =
        DfuSimulator::new(DfuConfiguration::stm32f411().with_fault(Fault::Stall { request: 1 }));
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let region = Region {
        offset: 0,
        size: 0x4000,
    };
    let error = block_on(backend.erase(region, &mut ())).unwrap_err();
    assert!(matches!(error, Error::Transport { .. }), "{error}");
    assert!(message(&error).contains("DFU_DNLOAD"), "{error}");
}

#[test]
fn a_device_that_stays_busy_ends_the_wait() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411().with_fault(Fault::StayBusy));
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let region = Region {
        offset: 0,
        size: 0x4000,
    };
    let error = block_on(backend.erase(region, &mut ())).unwrap_err();
    assert!(message(&error).contains("stayed busy"), "{error}");
    // The budget of the erase of a page is 30 s.
    assert!(simulator.elapsed().as_secs() <= 31);
}

#[test]
fn a_huge_poll_timeout_is_cut_to_five_seconds() {
    let simulator =
        DfuSimulator::new(DfuConfiguration::stm32f411().with_fault(Fault::PollTimeout(0xff_ffff)));
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let region = Region {
        offset: 0,
        size: 0x4000,
    };
    block_on(backend.erase(region, &mut ())).unwrap();
    // The device says 4.6 hours for each busy answer. One page took less than a minute.
    assert!(
        simulator.elapsed().as_secs() < 60,
        "{:?}",
        simulator.elapsed()
    );
}

#[test]
fn a_page_that_cannot_be_erased_is_an_error() {
    // One page that the host reads and writes but does not erase: the letter `e`.
    let simulator = with_flash(vec![run(1, 512, 5)]);
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let region = Region {
        offset: 0,
        size: 512,
    };
    let error = block_on(backend.erase(region, &mut ())).unwrap_err();
    assert!(message(&error).contains("cannot be erased"), "{error}");
    assert!(erased(&simulator).is_empty());
}

#[test]
fn a_region_that_is_refused_sends_nothing() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let region = Region {
        offset: 0,
        size: 0x100,
    };
    let error = block_on(backend.erase(region, &mut ())).unwrap_err();
    assert!(matches!(error, Error::MisalignedErase { .. }), "{error}");
    let region = Region {
        offset: 0x7_C000,
        size: 0x8000,
    };
    let error = block_on(backend.erase(region, &mut ())).unwrap_err();
    assert!(
        matches!(error, Error::OutsideDetectedFlash { .. }),
        "{error}"
    );
    assert!(erased(&simulator).is_empty());
}

#[test]
fn a_dfu_1_1_device_erases_by_itself() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let region = Region {
        offset: 0,
        size: 64,
    };
    let error = block_on(backend.erase(region, &mut ())).unwrap_err();
    assert!(message(&error).contains("erases by itself"), "{error}");
}

#[test]
fn an_erase_needs_a_connection() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let mut backend = DfuBackend::new(
        simulator.device(),
        &mut provider,
        None,
        DfuOptions::default(),
    )
    .unwrap();
    let region = Region {
        offset: 0,
        size: 0x4000,
    };
    let error = block_on(backend.erase(region, &mut ())).unwrap_err();
    assert!(matches!(error, Error::NotConnected { .. }), "{error}");
}

#[test]
fn a_device_that_stalls_the_status_while_it_erases_is_waited_for() {
    // The device says 10 ms, and stalls the next requests while it works, like an STM32L4.
    let region = Region {
        offset: 0,
        size: 0x4000,
    };
    let device = |stalls| {
        DfuConfiguration::stm32f411()
            .with_fault(Fault::PollTimeout(10))
            .with_fault(Fault::StallStatusWhileBusy(stalls))
    };
    let simulator = DfuSimulator::new(device(3));
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    block_on(backend.erase(region, &mut ())).unwrap();
    assert_eq!(erased(&simulator), [0x0800_0000]);
    // Four stalls in a row are an error, and the stall is not an error of the device state.
    let simulator = DfuSimulator::new(device(4));
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let error = block_on(backend.erase(region, &mut ())).unwrap_err();
    assert!(matches!(error, Error::Transport { .. }), "{error}");
}
