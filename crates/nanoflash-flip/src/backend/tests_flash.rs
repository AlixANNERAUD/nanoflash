use super::*;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use nanoflash_backend::backend::{Progress, ProgressEvent, ReadSink, Region, Segment, Stage};
use nanoflash_backend::error::ErrorClass;
use nanoflash_layout::manifest::{Protocol, ResetSequence};
use nanoflash_layout::transport::{
    DeviceFilter, Duration, InterfaceFilter, UsbFilter, UsbProvider,
};
use nanoflash_testing::{FlipConfiguration, FlipFault, FlipOperation, FlipSimulator, FlipTarget};
use pollster::block_on;
const TIMEOUT: Duration = Duration::from_secs(1);
const APP: usize = 12 * 1024;
const FLASH: usize = 16 * 1024;
const APP_END: u64 = APP as u64;
fn simulator() -> FlipSimulator {
    FlipSimulator::new(FlipConfiguration::atmega16u2())
}
fn simulator_with(fault: FlipFault) -> FlipSimulator {
    FlipSimulator::new(FlipConfiguration::atmega16u2().with_fault(fault))
}
fn connect(simulator: &FlipSimulator) -> FlipBackend<nanoflash_testing::FlipDevice> {
    let mut provider = simulator.provider();
    let filter = UsbFilter::new(DeviceFilter {
        vendor: 0x03eb,
        product: Some(0x2fef),
        serial_number: None,
    })
    .with_interface(InterfaceFilter::new(0xfe).with_subclass(1).with_protocol(2));
    let device = block_on(provider.open(&filter, TIMEOUT)).unwrap();
    let mut backend = FlipBackend::new(device, Some(ResetSequence::None)).unwrap();
    block_on(backend.connect()).unwrap();
    backend
}
#[derive(Default)]
struct Recorder(Vec<ProgressEvent>);
impl Progress for Recorder {
    fn report(&mut self, event: ProgressEvent) {
        self.0.push(event);
    }
}
fn done(recorder: &Recorder, stage: Stage) -> Vec<u64> {
    recorder
        .0
        .iter()
        .filter(|event| event.stage == stage)
        .map(|event| event.done)
        .collect()
}
#[derive(Default)]
struct Sink {
    chunks: Vec<(u64, Vec<u8>)>,
}
impl ReadSink for Sink {
    fn write(&mut self, offset: u64, chunk: &[u8]) -> Result<(), String> {
        self.chunks.push((offset, chunk.to_vec()));
        Ok(())
    }
}
fn sink_bytes(sink: &Sink) -> Vec<u8> {
    sink.chunks
        .iter()
        .flat_map(|(_, chunk)| chunk.iter().copied())
        .collect()
}
fn application() -> Region {
    Region {
        offset: 0,
        size: APP_END,
    }
}
fn data(length: usize) -> Vec<u8> {
    (0..length)
        .map(|index| u8::try_from(index % 251).unwrap_or(0))
        .collect()
}
fn segment(bytes: &[u8]) -> Segment<'_> {
    Segment {
        label: "application",
        offset: 0,
        data: bytes,
    }
}
#[test]
fn erase_clears_only_the_application_region() {
    let simulator = simulator();
    assert!(simulator.load_flash(0, &vec![0xaa; APP]));
    assert!(simulator.load_flash(APP, &vec![0x55; FLASH - APP]));
    let mut backend = connect(&simulator);
    let mut recorder = Recorder::default();
    block_on(backend.erase(application(), &mut recorder)).unwrap();
    assert!(simulator.flash()[..APP].iter().all(|byte| *byte == 0xff));
    assert!(simulator.flash()[APP..].iter().all(|byte| *byte == 0x55));
    assert_eq!(
        recorder.0,
        vec![ProgressEvent {
            stage: Stage::Erasing,
            offset: 0,
            done: APP_END,
            total: APP_END,
        }]
    );
    assert!(simulator.operations().contains(&FlipOperation::Download {
        block: 0,
        data: vec![0x04, 0x00, 0xff],
    }));
}
#[test]
fn write_verify_and_read_a_300_byte_image() {
    let simulator = simulator();
    let mut backend = connect(&simulator);
    let bytes = data(300);
    let image = segment(&bytes);
    let mut write = Recorder::default();
    block_on(backend.write(&[image], &mut write)).unwrap();
    assert_eq!(&simulator.flash()[..300], bytes.as_slice());
    assert!(simulator.flash()[300..APP].iter().all(|byte| *byte == 0xff));
    assert_eq!(done(&write, Stage::Writing), vec![128, 256, 300]);
    let blocks: Vec<u16> = simulator
        .operations()
        .iter()
        .filter_map(|operation| match operation {
            FlipOperation::Download { block, .. } => Some(*block),
            _ => None,
        })
        .collect();
    assert_eq!(blocks, vec![0, 1, 2]);
    let mut verify = Recorder::default();
    block_on(backend.verify(&[image], &mut verify)).unwrap();
    assert_eq!(done(&verify, Stage::Verifying), vec![128, 256, 300]);
    let mut sink = Sink::default();
    let mut read = Recorder::default();
    block_on(backend.read(
        Region {
            offset: 0,
            size: 300,
        },
        &mut sink,
        &mut read,
    ))
    .unwrap();
    assert_eq!(sink_bytes(&sink), bytes);
    assert_eq!(
        sink.chunks
            .iter()
            .map(|(offset, _)| *offset)
            .collect::<Vec<_>>(),
        vec![0, 128, 256]
    );
    assert_eq!(done(&read, Stage::Reading), vec![128, 256, 300]);
}
#[test]
fn a_full_application_image_verifies() {
    let simulator = simulator();
    assert!(simulator.load_flash(APP, &[0x5a; 16]));
    let mut backend = connect(&simulator);
    let bytes = data(APP);
    let image = segment(&bytes);
    let mut recorder = Recorder::default();
    block_on(backend.write(&[image], &mut recorder)).unwrap();
    block_on(backend.verify(&[image], &mut recorder)).unwrap();
    let flash = simulator.flash();
    assert_eq!(&flash[..APP], bytes.as_slice());
    assert_eq!(&flash[APP..APP + 16], &[0x5a; 16]);
    assert_eq!(done(&recorder, Stage::Writing).last(), Some(&APP_END));
    assert_eq!(done(&recorder, Stage::Verifying).last(), Some(&APP_END));
}
#[test]
fn invalid_plans_and_commands_are_refused_before_erase() {
    let simulator = simulator();
    let mut backend = connect(&simulator);
    let bytes = [0xaa; 16];
    let good = segment(&bytes);
    backend
        .check_plan(Some(application()), &[application()], &[good])
        .unwrap();
    let offset = Segment {
        label: "application",
        offset: 0x80,
        data: &bytes,
    };
    let large = vec![0u8; APP + 1];
    let large_image = segment(&large);
    let wrong = Region {
        offset: 0x1000,
        size: 0x2000,
    };
    let small_all = Region {
        offset: 0,
        size: 0x2000,
    };
    let boot_all = Region {
        offset: 0,
        size: FLASH as u64,
    };
    let results = [
        backend.check_plan(None, &[], &[offset]),
        backend.check_plan(None, &[], &[large_image]),
        backend.check_plan(None, &[wrong], &[good]),
        backend.check_plan(Some(small_all), &[], &[good]),
        backend.check_plan(Some(boot_all), &[], &[good]),
        backend.check_plan(None, &[], &[good, good]),
    ];
    for result in results {
        assert_eq!(result.unwrap_err().class(), ErrorClass::Input);
    }
    let message = backend
        .check_plan(None, &[], &[offset])
        .unwrap_err()
        .to_string();
    assert!(message.contains("0x80"), "{message}");
    let message = backend
        .check_plan(None, &[wrong], &[good])
        .unwrap_err()
        .to_string();
    assert!(message.contains("0x1000"), "{message}");
    let before = simulator.operations();
    for result in [
        block_on(backend.erase(wrong, &mut ())),
        block_on(backend.write(&[offset], &mut ())),
    ] {
        assert_eq!(result.unwrap_err().class(), ErrorClass::Input);
    }
    assert_eq!(simulator.operations(), before);
    assert!(simulator.flash()[..APP].iter().all(|byte| *byte == 0xff));
}
#[test]
fn verify_mismatch_is_a_verification_failure_without_reset() {
    let simulator = simulator_with(FlipFault::Mismatch { offset: 3 });
    let mut backend = connect(&simulator);
    let bytes = vec![0x40; 300];
    let image = segment(&bytes);
    block_on(backend.write(&[image], &mut ())).unwrap();
    let mut recorder = Recorder::default();
    let error = block_on(backend.verify(&[image], &mut recorder)).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Verification);
    match error {
        Error::ReadBackDiffers {
            label,
            offset,
            expected,
            actual,
        } => {
            assert_eq!(label, "application");
            assert_eq!((offset, expected, actual), (3, 0x40, 0x40 ^ 0xff));
        }
        other => panic!("expected a read-back difference, got {other:?}"),
    }
    assert!(done(&recorder, Stage::Verifying).is_empty());
    assert!(!simulator.application_started());
    assert!(!simulator.operations().iter().any(|operation| {
        matches!(operation, FlipOperation::Download { data, .. } if data == &[0x04, 0x03, 0x00])
    }));
}
#[test]
fn read_works_before_write_and_can_read_the_bootloader() {
    let simulator = simulator();
    assert!(simulator.load_flash(APP, &[0x5a; 16]));
    let mut backend = connect(&simulator);
    let mut sink = Sink::default();
    let mut recorder = Recorder::default();
    block_on(backend.read(application(), &mut sink, &mut recorder)).unwrap();
    assert!(sink_bytes(&sink).iter().all(|byte| *byte == 0xff));
    assert_eq!(done(&recorder, Stage::Reading).last(), Some(&APP_END));
    let mut boot = Sink::default();
    block_on(backend.read(
        Region {
            offset: APP_END,
            size: 16,
        },
        &mut boot,
        &mut (),
    ))
    .unwrap();
    assert_eq!(sink_bytes(&boot), vec![0x5a; 16]);
    let mut outside = Sink::default();
    let error = block_on(backend.read(
        Region {
            offset: FLASH as u64 - 16,
            size: 32,
        },
        &mut outside,
        &mut (),
    ))
    .unwrap_err();
    assert!(matches!(error, Error::ReadOutsideFlash { .. }));
    assert_eq!(error.class(), ErrorClass::Input);
    assert!(outside.chunks.is_empty());
}
#[test]
fn faults_stall_fail_timeout_and_read_protection_are_bounded() {
    let simulator = simulator_with(FlipFault::Stall { request: 1 });
    let mut backend = connect(&simulator);
    let error = block_on(backend.erase(application(), &mut ())).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device);
    assert!(error.to_string().contains("stalled"), "{error}");
    let simulator = simulator_with(FlipFault::Fail {
        target: FlipTarget::Erase,
        status: 0x04,
    });
    assert!(simulator.load_flash(0, &[0xaa; 128]));
    let mut backend = connect(&simulator);
    let error = block_on(backend.erase(application(), &mut ())).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device);
    assert!(error.to_string().contains("errERASE"), "{error}");
    assert_eq!(simulator.flash()[0], 0xaa);
    let simulator = simulator_with(FlipFault::StayBusy);
    let mut backend = connect(&simulator);
    let error = block_on(backend.erase(application(), &mut ())).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device);
    assert!(error.to_string().contains("stayed busy"), "{error}");
    let simulator = simulator_with(FlipFault::Stall { request: 2 });
    let mut backend = connect(&simulator);
    let bytes = [0u8; 128];
    let image = segment(&bytes);
    let error = block_on(backend.verify(&[image], &mut ())).unwrap_err();
    assert!(matches!(
        error,
        Error::ReadNotSupported {
            protocol: Protocol::Flip,
            range: Some((0, 128)),
            ..
        }
    ));
}
#[test]
fn reset_to_application_leaves_the_bus_and_returns_not_connected() {
    let simulator = simulator();
    let mut backend = connect(&simulator);
    block_on(backend.reset_to_application()).unwrap();
    assert!(simulator.application_started());
    assert!(!simulator.is_on_bus());
    assert!(simulator.operations().contains(&FlipOperation::Download {
        block: 0,
        data: vec![0x04, 0x03, 0x00],
    }));
    let error = block_on(backend.reset_to_application()).unwrap_err();
    assert!(matches!(
        error,
        Error::NotConnected {
            protocol: Protocol::Flip
        }
    ));
    assert_eq!(error.class(), ErrorClass::Input);
    simulator.enter_dfu_mode();
    assert!(simulator.is_on_bus());
    let _backend = connect(&simulator);
}
