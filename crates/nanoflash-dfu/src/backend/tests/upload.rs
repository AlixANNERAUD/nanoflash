use super::*;
use nanoflash_backend::backend::{Backend, ProgressEvent, ReadSink, Region, Stage};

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

/// The numbers of the blocks that the device sent.
fn uploads(simulator: &DfuSimulator) -> Vec<u16> {
    simulator
        .operations()
        .into_iter()
        .filter_map(|operation| match operation {
            Operation::Upload { block } => Some(block),
            _ => None,
        })
        .collect()
}

/// Collects what a read delivers.
#[derive(Default)]
struct Collector {
    chunks: Vec<(u64, Vec<u8>)>,
}

impl ReadSink for Collector {
    fn write(&mut self, offset: u64, chunk: &[u8]) -> Result<(), String> {
        self.chunks.push((offset, chunk.to_vec()));
        Ok(())
    }
}

#[test]
fn verifies_what_a_dfuse_device_holds() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    assert!(backend.can_verify());
    let data = image(5000);
    let segments = [segment("application", 0x4000, &data)];
    block_on(backend.write(&segments, &mut ())).unwrap();
    let mut events = Events(Vec::new());
    block_on(backend.verify(&segments, &mut events)).unwrap();
    // The blocks of 2048 and 2048 bytes, from block 2, then the block of 904 bytes as block 2 after
    // a new address pointer.
    assert_eq!(uploads(&simulator), [2, 3, 2]);
    let done: Vec<u64> = events.0.iter().map(|event| event.done).collect();
    assert_eq!(done, [2048, 4096, 5000]);
    assert!(
        events
            .0
            .iter()
            .all(|event| event.stage == Stage::Verifying && event.total == 5000)
    );
    // The last address pointer is at the short block, and an abort brings the device to dfuIDLE.
    let operations = simulator.operations();
    let pointers: Vec<&Operation> = operations
        .iter()
        .filter(|operation| matches!(operation, Operation::SetPointer(_)))
        .collect();
    assert_eq!(pointers.last(), Some(&&Operation::SetPointer(0x0800_5000)));
    assert_eq!(simulator.state(), 2);
}

#[test]
fn reads_a_range_that_ends_with_one_byte() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(4097);
    block_on(backend.write(&[segment("application", 0x4000, &data)], &mut ())).unwrap();
    let mut sink = Collector::default();
    let region = Region {
        offset: 0x4000,
        size: 4097,
    };
    block_on(backend.read(region, &mut sink, &mut ())).unwrap();
    let all: Vec<u8> = sink
        .chunks
        .iter()
        .flat_map(|(_, chunk)| chunk.clone())
        .collect();
    assert_eq!(all, data);
    // One byte at the end of the flash comes with its neighbour before it.
    let mut sink = Collector::default();
    let region = Region {
        offset: 0x7_FFFF,
        size: 1,
    };
    block_on(backend.read(region, &mut sink, &mut ())).unwrap();
    assert_eq!(sink.chunks, [(0x7_FFFF, vec![0xFF])]);
}

#[test]
fn a_byte_that_differs_gives_its_flash_offset() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(5000);
    block_on(backend.write(&[segment("application", 0x4000, &data)], &mut ())).unwrap();
    let mut other = data.clone();
    other[3000] ^= 0xff;
    let error =
        block_on(backend.verify(&[segment("application", 0x4000, &other)], &mut ())).unwrap_err();
    match error {
        Error::ReadBackDiffers {
            label,
            offset,
            expected,
            actual,
        } => {
            assert_eq!(label, "application");
            assert_eq!(offset, 0x4000 + 3000);
            assert_eq!((expected, actual), (other[3000], data[3000]));
        }
        other => panic!("{other}"),
    }
}

#[test]
fn verifies_across_the_end_of_the_block_numbers() {
    let mut configuration = flash_configuration(vec![run(64, 0x1_0000, 7)]);
    configuration.transfer_size = 64;
    let simulator = DfuSimulator::new(configuration);
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(65_536 * 64);
    let segments = [segment("big", 0, &data)];
    block_on(backend.write(&segments, &mut ())).unwrap();
    block_on(backend.verify(&segments, &mut ())).unwrap();
    // Block 65535 is the last one of a run: the next one sets the address pointer again.
    let blocks = uploads(&simulator);
    assert_eq!(blocks.len(), 65_536);
    assert_eq!((blocks[0], blocks[65_533], blocks[65_534]), (2, 65_535, 2));
}

#[test]
fn a_read_protected_device_explains_the_refusal() {
    let simulator =
        DfuSimulator::new(DfuConfiguration::stm32f411().with_fault(Fault::ReadProtected));
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(100);
    let error = block_on(backend.verify(&[segment("a", 0, &data)], &mut ())).unwrap_err();
    assert!(message(&error).contains("read protection"), "{error}");
    assert!(message(&error).contains("0x08000000"), "{error}");
}

#[test]
fn the_neighbour_of_a_last_byte_is_in_a_page_that_can_be_read() {
    // The second page cannot be read. The last byte of the first page comes with the byte before.
    let simulator = with_flash(vec![run(1, 0x1000, 7), run(1, 0x1000, 6)]);
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(0x1000);
    block_on(backend.write(&[segment("a", 0, &data)], &mut ())).unwrap();
    let mut sink = Collector::default();
    let region = Region {
        offset: 0xFFF,
        size: 1,
    };
    block_on(backend.read(region, &mut sink, &mut ())).unwrap();
    assert_eq!(sink.chunks, [(0xFFF, vec![data[0xFFF]])]);
}

#[test]
fn a_stall_of_an_upload_is_not_always_a_read_protection() {
    let simulator =
        DfuSimulator::new(DfuConfiguration::stm32f411().with_fault(Fault::Stall { request: 2 }));
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(100);
    let error = block_on(backend.verify(&[segment("a", 0, &data)], &mut ())).unwrap_err();
    assert!(message(&error).contains("stalled the request"), "{error}");
    assert!(!message(&error).contains("read protection"), "{error}");
}

#[test]
fn reads_a_range_of_a_dfuse_memory() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(5000);
    block_on(backend.write(&[segment("a", 0x4000, &data)], &mut ())).unwrap();
    let region = Region {
        offset: 0x4000 + 100,
        size: 3000,
    };
    let mut sink = Collector::default();
    let mut events = Events(Vec::new());
    block_on(backend.read(region, &mut sink, &mut events)).unwrap();
    let offsets: Vec<u64> = sink.chunks.iter().map(|(offset, _)| *offset).collect();
    assert_eq!(offsets, [0x4064, 0x4064 + 2048]);
    let bytes: Vec<u8> = sink
        .chunks
        .into_iter()
        .flat_map(|(_, chunk)| chunk)
        .collect();
    assert_eq!(bytes, &data[100..3100]);
    assert_eq!(
        events.0.last().map(|event| (event.stage, event.done)),
        Some((Stage::Reading, 3000))
    );
    // An erased flash reads as 0xFF.
    let mut sink = Collector::default();
    block_on(backend.read(
        Region {
            offset: 0,
            size: 100,
        },
        &mut sink,
        &mut (),
    ))
    .unwrap();
    assert_eq!(sink.chunks, [(0, vec![0xFF; 100])]);
}

#[test]
fn a_read_outside_the_flash_and_a_failing_sink_are_errors() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let region = Region {
        offset: 0x7_FF00,
        size: 0x200,
    };
    let error = block_on(backend.read(region, &mut Collector::default(), &mut ())).unwrap_err();
    assert!(
        matches!(
            error,
            Error::ReadOutsideFlash {
                flash_size: 0x8_0000,
                ..
            }
        ),
        "{error}"
    );
    let mut failing = |_: u64, _: &[u8]| -> Result<(), String> { Err("disk full".into()) };
    let error = block_on(backend.read(
        Region {
            offset: 0,
            size: 100,
        },
        &mut failing,
        &mut (),
    ))
    .unwrap_err();
    assert!(
        matches!(error, Error::ReadOutput { offset: 0, .. }),
        "{error}"
    );
}

#[test]
fn a_device_that_cannot_upload_cannot_verify_or_read() {
    // Download, no upload.
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411().with_attributes(0x09));
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    assert!(!backend.can_verify());
    let data = image(100);
    let error = block_on(backend.verify(&[segment("a", 0, &data)], &mut ())).unwrap_err();
    assert!(
        matches!(
            error,
            Error::ReadNotSupported {
                protocol: Protocol::Dfu,
                ..
            }
        ),
        "{error}"
    );
    let region = Region {
        offset: 0,
        size: 16,
    };
    let error = block_on(backend.read(region, &mut Collector::default(), &mut ())).unwrap_err();
    match error {
        Error::ReadNotSupported { range, .. } => assert_eq!(range, Some((0, 16))),
        other => panic!("{other}"),
    }
    assert!(uploads(&simulator).is_empty());
}

#[test]
fn verifies_what_a_dfu_1_1_device_holds() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(200);
    let segments = [segment("firmware", 0, &data)];
    block_on(backend.write(&segments, &mut ())).unwrap();
    assert!(backend.can_verify());
    block_on(backend.verify(&segments, &mut ())).unwrap();
    // The blocks of a DFU 1.1 upload start at 0.
    assert_eq!(uploads(&simulator)[..4], [0, 1, 2, 3]);
    let mut other = data.clone();
    other[130] ^= 1;
    let error = block_on(backend.verify(&[segment("firmware", 0, &other)], &mut ())).unwrap_err();
    assert!(
        matches!(error, Error::ReadBackDiffers { offset: 130, .. }),
        "{error}"
    );
}

#[test]
fn reads_a_range_of_a_dfu_1_1_firmware() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1());
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    let data = image(200);
    block_on(backend.write(&[segment("firmware", 0, &data)], &mut ())).unwrap();
    let region = Region {
        offset: 100,
        size: 50,
    };
    let mut sink = Collector::default();
    block_on(backend.read(region, &mut sink, &mut ())).unwrap();
    let bytes: Vec<u8> = sink
        .chunks
        .iter()
        .flat_map(|(_, chunk)| chunk.clone())
        .collect();
    assert_eq!(bytes, &data[100..150]);
    assert_eq!(sink.chunks[0].0, 100);
    // The memory of the device has 16 KiB.
    let region = Region {
        offset: 0,
        size: 20_000,
    };
    let error = block_on(backend.read(region, &mut Collector::default(), &mut ())).unwrap_err();
    assert!(message(&error).contains("holds 0x4000 bytes"), "{error}");
}

#[test]
fn a_dfu_1_1_device_that_is_not_tolerant_cannot_verify() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1().with_attributes(0x03));
    let mut provider = simulator.provider();
    let mut backend = connected(&simulator, &mut provider);
    assert!(!backend.can_verify());
    let data = image(100);
    let segments = [segment("firmware", 0, &data)];
    block_on(backend.write(&segments, &mut ())).unwrap();
    let error = block_on(backend.verify(&segments, &mut ())).unwrap_err();
    assert!(matches!(error, Error::ReadNotSupported { .. }), "{error}");
}

#[test]
fn can_verify_is_false_before_a_connection() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let mut backend = DfuBackend::new(
        simulator.device(),
        &mut provider,
        None,
        DfuOptions::default(),
    )
    .unwrap();
    assert!(!backend.can_verify());
    let error = block_on(backend.verify(&[], &mut ())).unwrap_err();
    assert!(matches!(error, Error::NotConnected { .. }), "{error}");
}

/// The sequence of `flash`, over the trait only.
async fn flash<B: Backend>(backend: &mut B, data: &[u8]) -> Result<(), Error> {
    let information = backend.connect().await?;
    assert_eq!(information.protocol, Protocol::Dfu);
    let segments = [Segment {
        label: "application",
        offset: 0,
        data,
    }];
    backend.check_plan(None, &[], &segments)?;
    backend.write(&segments, &mut ()).await?;
    backend.verify(&segments, &mut ()).await?;
    backend.reset_to_application().await
}

#[test]
fn works_through_the_backend_trait() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let mut backend = DfuBackend::new(
        simulator.device(),
        &mut provider,
        None,
        DfuOptions::default(),
    )
    .unwrap();
    let data = image(3000);
    block_on(flash(&mut backend, &data)).unwrap();
    assert_eq!(&simulator.flash()[..3000], data.as_slice());
    assert!(simulator.application_started());
}
