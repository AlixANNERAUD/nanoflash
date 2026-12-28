use super::*;
use crate::Stm32SerialOptions;
use alloc::string::ToString;
use alloc::vec;
use nanoflash_testing::{
    Stm32SerialConfiguration, Stm32SerialFault, Stm32SerialOperation, Stm32SerialPort,
    Stm32SerialSimulator,
};
use pollster::block_on;

type Simulated = Stm32SerialBackend<Stm32SerialPort>;

fn connected(configuration: Stm32SerialConfiguration) -> (Stm32SerialSimulator, Simulated) {
    let simulator = Stm32SerialSimulator::new(configuration);
    let options = Stm32SerialOptions::default();
    let mut backend = Stm32SerialBackend::new(simulator.port(), None, options).unwrap();
    block_on(backend.connect(&mut ())).unwrap();
    (simulator, backend)
}

fn segment(label: &'static str, offset: u64, data: &'static [u8]) -> Segment<'static> {
    Segment {
        label,
        offset,
        data,
    }
}

fn region(offset: u64, size: u64) -> Region {
    Region { offset, size }
}

/// The erases of the session, as page numbers.
fn erases(simulator: &Stm32SerialSimulator) -> Vec<Vec<u16>> {
    let erase = |operation| match operation {
        Stm32SerialOperation::Erase(pages) => Some(pages),
        _ => None,
    };
    simulator
        .operations()
        .into_iter()
        .filter_map(erase)
        .collect()
}

/// An image of 1030 bytes that no erased flash holds.
static IMAGE: [u8; 1030] = [0x5a; 1030];

#[test]
fn write_erases_the_pages_of_the_image_only() {
    for (configuration, offset, pages, end) in [
        (
            Stm32SerialConfiguration::stm32f103(),
            0x800,
            vec![2, 3],
            0x1000,
        ),
        (
            Stm32SerialConfiguration::stm32f411(),
            0x4000,
            vec![1],
            0x8000,
        ),
    ] {
        let (simulator, mut backend) = connected(configuration);
        assert!(simulator.load_flash(0, &vec![0x11; 0x1_0000]));
        let segments = [segment("application", offset, &IMAGE)];
        backend.check_plan(None, &[], &segments).unwrap();
        assert!(backend.starts_after_failure());
        let start = usize::try_from(offset).unwrap();
        let mut events = Vec::new();
        let mut progress = |event: ProgressEvent| events.push(event);
        block_on(backend.write(&segments, &mut progress)).unwrap();
        assert!(!backend.starts_after_failure());
        block_on(backend.verify(&segments, &mut progress)).unwrap();
        let first = events.first().unwrap();
        let erased = (end - start) as u64;
        assert_eq!(
            (first.stage, first.done, first.total),
            (Stage::Erasing, erased, erased)
        );
        let last = events.last().unwrap();
        assert_eq!(
            (last.stage, last.done, last.total),
            (Stage::Verifying, 1030, 1030)
        );
        assert_eq!(erases(&simulator), [pages]);
        let flash = simulator.flash();
        assert!(flash[..start].iter().all(|byte| *byte == 0x11));
        assert_eq!(&flash[start..start + 1030], &IMAGE);
        assert!(flash[start + 1030..end].iter().all(|byte| *byte == 0xff));
        assert!(flash[end..0x1_0000].iter().all(|byte| *byte == 0x11));
    }
}

#[test]
fn a_page_is_not_erased_twice() {
    let (simulator, mut backend) = connected(Stm32SerialConfiguration::stm32f103());
    let mut done = Vec::new();
    let all = region(0, 128 * 1024);
    let mut progress = |event: ProgressEvent| done.push(event.done);
    block_on(backend.erase(all, &mut progress)).unwrap();
    // 128 pages, 16 for each command.
    assert_eq!(done, (1..=8).map(|step| step * 0x4000).collect::<Vec<_>>());
    assert_eq!(erases(&simulator).len(), 8);
    block_on(backend.write(&[segment("a", 0, &IMAGE)], &mut ())).unwrap();
    assert_eq!(erases(&simulator).len(), 8);
    // The pages of the image are not blank any more.
    block_on(backend.write(&[segment("a", 0, &IMAGE)], &mut ())).unwrap();
    assert_eq!(erases(&simulator).last(), Some(&vec![0, 1]));
}

#[test]
fn a_large_sector_has_its_own_command() {
    let (simulator, mut backend) = connected(Stm32SerialConfiguration::stm32f411());
    block_on(backend.erase(region(0, 512 * 1024), &mut ())).unwrap();
    assert_eq!(
        erases(&simulator),
        [vec![0, 1, 2, 3, 4], vec![5], vec![6], vec![7]]
    );
}

#[test]
fn the_plan_is_refused_before_the_first_erase() {
    let (simulator, backend) = connected(Stm32SerialConfiguration::stm32f411());
    let image = |offset| segment("application", offset, &IMAGE);
    let cases: [(Vec<Region>, Vec<Segment<'_>>, &str); 6] = [
        (
            vec![],
            vec![image(0x400)],
            "must start on a page of the flash: the page at 0x400 is 0x0..0x4000",
        ),
        (
            vec![region(0, 0x5000)],
            vec![],
            "must start and end on a page",
        ),
        (vec![], vec![image(0x8_0000)], "passes 0x80000"),
        (vec![region(0x6_0000, 0x4_0000)], vec![], "passes 0x80000"),
        (vec![], vec![image(u64::MAX)], "passes 0x80000"),
        (
            vec![],
            vec![image(0), segment("b", 0, &[1])],
            "share the page at 0x0",
        ),
    ];
    for (erases, segments, expected) in cases {
        let error = backend.check_plan(None, &erases, &segments).unwrap_err();
        assert_eq!(error.class(), ErrorClass::Input);
        assert!(error.to_string().contains(expected), "{error}");
    }
    assert!(erases(&simulator).is_empty());
}

#[test]
fn erase_names_the_pages_to_255_only() {
    // XL density has 512 pages of 2 KiB: here the size of the flash is not known, and the
    // bootloader has `Erase`.
    let (simulator, mut backend) = connected(
        Stm32SerialConfiguration::stm32f103()
            .with_device_identifier(0x430)
            .with_fault(Stm32SerialFault::FlashSizeUnreadable),
    );
    let error = block_on(backend.erase(region(0x8_0000, 0x800), &mut ())).unwrap_err();
    assert!(error.to_string().contains("the page 256"), "{error}");
    assert!(erases(&simulator).is_empty());
}

#[test]
fn a_read_protected_chip_refuses_everything_with_the_reason() {
    let (simulator, mut backend) =
        connected(Stm32SerialConfiguration::stm32f103().with_read_protection());
    let segments = [segment("a", 0, &IMAGE)];
    let mut sink = |_: u64, _: &[u8]| Ok(());
    let errors = [
        backend.check_plan(None, &[], &segments).unwrap_err(),
        block_on(backend.erase(region(0, 0x400), &mut ())).unwrap_err(),
        block_on(backend.write(&segments, &mut ())).unwrap_err(),
        block_on(backend.verify(&segments, &mut ())).unwrap_err(),
        block_on(backend.read(region(0, 4), &mut sink, &mut ())).unwrap_err(),
        block_on(backend.reset_to_application()).unwrap_err(),
    ];
    for error in errors {
        assert_eq!(error.class(), ErrorClass::Device);
        assert!(error.to_string().contains("STM32CubeProgrammer"), "{error}");
    }
    assert!(simulator.operations().is_empty());
}

#[test]
fn a_write_protected_page_is_found_after_its_erase() {
    let (simulator, mut backend) = connected(
        Stm32SerialConfiguration::stm32f103().with_fault(Stm32SerialFault::WriteProtected(1)),
    );
    assert!(simulator.load_flash(0x400, &[0; 4]));
    let error = block_on(backend.write(&[segment("a", 0, &IMAGE)], &mut ())).unwrap_err();
    let text = error.to_string();
    assert!(
        text.contains("0x08000400") && text.contains("write protection"),
        "{text}"
    );
}

#[test]
fn a_byte_that_does_not_read_back_fails_the_check() {
    let (_, mut backend) = connected(
        Stm32SerialConfiguration::stm32f103().with_fault(Stm32SerialFault::StuckByte(0x305)),
    );
    let segments = [segment("application", 0, &IMAGE)];
    // The page is blank for the check of its start, which reads 256 bytes.
    block_on(backend.write(&segments, &mut ())).unwrap();
    let error = block_on(backend.verify(&segments, &mut ())).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Verification);
    let text = error.to_string();
    assert!(
        text.contains("0x08000305 is 0x00 instead of 0x5a"),
        "{text}"
    );
}

#[test]
fn read_gives_every_byte_once() {
    let (simulator, mut backend) = connected(Stm32SerialConfiguration::stm32f411());
    let content: Vec<u8> = (0..700_u16).map(|value| (value % 251) as u8).collect();
    assert!(simulator.load_flash(0x101, &content));
    let mut read = Vec::new();
    let mut sink = |offset: u64, chunk: &[u8]| {
        assert_eq!(offset, 0x101 + length(&read));
        read.extend_from_slice(chunk);
        Ok(())
    };
    block_on(backend.read(region(0x101, 700), &mut sink, &mut ())).unwrap();
    assert_eq!(read, content);
    let mut sink = |_: u64, _: &[u8]| Ok(());
    let error = block_on(backend.read(region(0x7_ffff, 2), &mut sink, &mut ())).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Input);
}

#[test]
fn the_application_starts_when_there_is_one() {
    let (simulator, mut backend) = connected(Stm32SerialConfiguration::stm32f103());
    let error = block_on(backend.reset_to_application()).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("no application at address 0x08000000"),
        "{error}"
    );
    assert!(!simulator.application_runs());
    block_on(backend.write(&[segment("a", 0, &IMAGE)], &mut ())).unwrap();
    block_on(backend.reset_to_application()).unwrap();
    assert!(simulator.application_runs());
    assert_eq!(
        simulator.operations().last(),
        Some(&Stm32SerialOperation::Go(0x0800_0000))
    );
    // The session ended with the bootloader.
    let error = block_on(backend.reset_to_application()).unwrap_err();
    assert!(matches!(error, Error::NotConnected { .. }));
}

#[test]
fn a_command_that_fails_names_its_address() {
    let silent = |command| Stm32SerialFault::SilentAfter { command, after: 1 };
    for (fault, expected) in [
        (
            Stm32SerialFault::Refuse(0x43),
            "refused the erase at address 0x08000000",
        ),
        (
            Stm32SerialFault::Refuse(0x31),
            "refused the write at address 0x08000000",
        ),
        (
            silent(0x31),
            "stopped to answer during the write at address 0x08000100",
        ),
        // The first read is the size of the flash.
        (
            silent(0x11),
            "stopped to answer during the read at address 0x08000000",
        ),
    ] {
        let (_, mut backend) = connected(Stm32SerialConfiguration::stm32f103().with_fault(fault));
        let error = block_on(backend.write(&[segment("a", 0, &IMAGE)], &mut ())).unwrap_err();
        assert_eq!(error.class(), ErrorClass::Device);
        assert!(error.to_string().contains(expected), "{error}");
    }
}
