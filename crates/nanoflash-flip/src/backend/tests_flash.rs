use super::*;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use nanoflash_backend::backend::{
    Backend, Progress, ProgressEvent, ReadSink, Region, Segment, Stage,
};
use nanoflash_backend::error::ErrorClass;
use nanoflash_layout::manifest::{Protocol, ResetSequence};
use nanoflash_layout::transport::{
    DeviceFilter, Duration, InterfaceFilter, TransportError, UsbFilter, UsbProvider,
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
fn connect_with(
    simulator: &FlipSimulator,
    protocol: u8,
) -> FlipBackend<nanoflash_testing::FlipDevice> {
    let mut provider = simulator.provider();
    let filter = UsbFilter::new(DeviceFilter {
        vendor: 0x03eb,
        product: Some(0x2fef),
        serial_number: None,
    })
    .with_interface(
        InterfaceFilter::new(0xfe)
            .with_subclass(1)
            .with_protocol(protocol),
    );
    let device = block_on(provider.open(&filter, TIMEOUT)).unwrap();
    let mut backend = FlipBackend::new(device, Some(ResetSequence::None)).unwrap();
    block_on(Backend::connect(&mut backend)).unwrap();
    backend
}
fn connect(simulator: &FlipSimulator) -> FlipBackend<nanoflash_testing::FlipDevice> {
    connect_with(simulator, 2)
}
fn chip_erases(simulator: &FlipSimulator) -> usize {
    simulator
        .operations()
        .iter()
        .filter(|operation| {
            matches!(
                operation,
                FlipOperation::Download { data, .. } if data == &[0x04, 0x00, 0xff]
            )
        })
        .count()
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
fn region(offset: u64, size: u64) -> Region {
    Region { offset, size }
}
fn application() -> Region {
    region(0, APP_END)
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
    block_on(Backend::erase(&mut backend, application(), &mut recorder)).unwrap();
    assert!(simulator.flash()[..APP].iter().all(|byte| *byte == 0xff));
    assert!(simulator.flash()[APP..].iter().all(|byte| *byte == 0x55));
    assert_eq!(
        recorder.0,
        [ProgressEvent {
            stage: Stage::Erasing,
            offset: 0,
            done: APP_END,
            total: APP_END,
        }]
    );
    let bytes = data(16);
    block_on(Backend::write(&mut backend, &[segment(&bytes)], &mut ())).unwrap();
    assert_eq!(chip_erases(&simulator), 1);
    assert_eq!(&simulator.flash()[..16], bytes.as_slice());
}
#[test]
fn write_verify_and_read_a_300_byte_image() {
    let simulator = simulator();
    let mut backend = connect(&simulator);
    let bytes = data(300);
    let image = segment(&bytes);
    let mut write = Recorder::default();
    block_on(Backend::write(&mut backend, &[image], &mut write)).unwrap();
    assert_eq!(&simulator.flash()[..300], bytes.as_slice());
    assert!(simulator.flash()[300..APP].iter().all(|byte| *byte == 0xff));
    assert_eq!(done(&write, Stage::Writing), [128, 256, 300]);
    let blocks: Vec<u16> = simulator
        .operations()
        .iter()
        .filter_map(|operation| match operation {
            FlipOperation::Download { block, .. } => Some(*block),
            _ => None,
        })
        .collect();
    assert_eq!(blocks, [0, 1, 2, 3, 4]);
    assert!(simulator.operations().contains(&FlipOperation::Download {
        block: 4,
        data: Vec::new(),
    }));
    let mut verify = Recorder::default();
    block_on(Backend::verify(&mut backend, &[image], &mut verify)).unwrap();
    assert_eq!(done(&verify, Stage::Verifying), [128, 256, 300]);
    let mut sink = Sink::default();
    let mut read = Recorder::default();
    block_on(Backend::read(
        &mut backend,
        region(0, 300),
        &mut sink,
        &mut read,
    ))
    .unwrap();
    assert_eq!(sink_bytes(&sink), bytes);
    assert_eq!(done(&read, Stage::Reading), [128, 256, 300]);
    let full = data(APP);
    let full_image = segment(&full);
    assert!(simulator.load_flash(APP, &[0x5a; 16]));
    block_on(Backend::write(&mut backend, &[full_image], &mut ())).unwrap();
    block_on(Backend::verify(&mut backend, &[full_image], &mut ())).unwrap();
    assert_eq!(&simulator.flash()[..APP], full.as_slice());
    assert_eq!(&simulator.flash()[APP..APP + 16], &[0x5a; 16]);
}
#[test]
fn write_erases_an_old_application_without_an_explicit_erase() {
    let simulator = simulator();
    assert!(simulator.load_flash(0, &vec![0x00; APP]));
    let mut backend = connect(&simulator);
    let bytes = data(300);
    let image = segment(&bytes);
    block_on(backend.write(&[image], &mut ())).unwrap();
    assert_eq!(&simulator.flash()[..300], bytes.as_slice());
    assert!(simulator.flash()[300..APP].iter().all(|byte| *byte == 0xff));
    assert_eq!(chip_erases(&simulator), 1);
    let mut verify = Recorder::default();
    block_on(backend.verify(&[image], &mut verify)).unwrap();
    assert_eq!(done(&verify, Stage::Verifying), [128, 256, 300]);
}

#[test]
fn a_second_write_erases_the_first_application_again() {
    let simulator = simulator();
    let mut backend = connect(&simulator);
    let first = [0x0f; 128];
    let second = [0xf0; 128];
    block_on(Backend::write(&mut backend, &[segment(&first)], &mut ())).unwrap();
    assert_eq!(&simulator.flash()[..128], first.as_slice());
    block_on(Backend::write(&mut backend, &[segment(&second)], &mut ())).unwrap();
    assert_eq!(&simulator.flash()[..128], second.as_slice());
    assert_eq!(chip_erases(&simulator), 2);
}

#[test]
fn every_operation_clears_an_error_left_by_a_failed_erase() {
    let simulator = simulator_with(FlipFault::Fail {
        target: FlipTarget::Erase,
        status: 0x04,
    });
    let mut backend = connect(&simulator);
    let error = block_on(Backend::erase(&mut backend, application(), &mut ())).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device);
    block_on(Backend::write(
        &mut backend,
        &[segment(&data(128))],
        &mut (),
    ))
    .unwrap();

    let simulator = simulator_with(FlipFault::Fail {
        target: FlipTarget::Erase,
        status: 0x04,
    });
    let mut backend = connect(&simulator);
    let error = block_on(Backend::erase(&mut backend, application(), &mut ())).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device);
    let erased = [0xff; 128];
    block_on(Backend::verify(&mut backend, &[segment(&erased)], &mut ())).unwrap();

    let simulator = simulator_with(FlipFault::Fail {
        target: FlipTarget::Erase,
        status: 0x04,
    });
    let mut backend = connect(&simulator);
    let error = block_on(Backend::erase(&mut backend, application(), &mut ())).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device);
    let mut sink = Sink::default();
    block_on(Backend::read(
        &mut backend,
        region(0, 128),
        &mut sink,
        &mut (),
    ))
    .unwrap();
    assert_eq!(sink_bytes(&sink), erased);

    let simulator = simulator_with(FlipFault::Fail {
        target: FlipTarget::Erase,
        status: 0x04,
    });
    let mut backend = connect(&simulator);
    let error = block_on(Backend::erase(&mut backend, application(), &mut ())).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device);
    block_on(Backend::reset_to_application(&mut backend)).unwrap();
    assert!(simulator.application_started());
}

#[test]
fn invalid_plans_and_commands_are_refused_before_erase() {
    let simulator = simulator();
    let mut backend = connect(&simulator);
    let bytes = [0xaa; 16];
    let good = segment(&bytes);
    let offset = Segment {
        label: "application",
        offset: 0x80,
        data: &bytes,
    };
    let large = vec![0u8; APP + 1];
    let wrong = region(0x1000, 0x2000);
    let results = [
        (Backend::check_plan(&backend, None, &[], &[offset]), "0x80"),
        (backend.check_plan(None, &[], &[segment(&large)]), "0x3000"),
        (backend.check_plan(None, &[wrong], &[good]), "0x1000"),
        (
            backend.check_plan(Some(region(0, 0x2000)), &[], &[good]),
            "0x2000",
        ),
        (
            backend.check_plan(Some(region(0, FLASH as u64)), &[], &[good]),
            "0x4000",
        ),
        (backend.check_plan(None, &[], &[good, good]), "both start"),
    ];
    for (result, expected) in results {
        let error = result.unwrap_err();
        assert_eq!(error.class(), ErrorClass::Input);
        assert!(error.to_string().contains(expected), "{error}");
    }
    let before = simulator.operations();
    for result in [
        block_on(Backend::erase(&mut backend, wrong, &mut ())),
        block_on(Backend::write(&mut backend, &[offset], &mut ())),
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
        } => assert_eq!(
            (label.as_str(), offset, expected, actual),
            ("application", 3, 0x40, 0x40 ^ 0xff)
        ),
        other => panic!("expected a read-back difference, got {other:?}"),
    }
    assert!(done(&recorder, Stage::Verifying).is_empty());
    assert!(!simulator.application_started());
    assert!(!simulator.operations().iter().any(|operation| {
        matches!(operation, FlipOperation::Download { data, .. } if data == &[0x04, 0x03, 0x01, 0x00, 0x00])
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
    block_on(backend.read(region(APP_END, 16), &mut boot, &mut ())).unwrap();
    assert_eq!(sink_bytes(&boot), [0x5a; 16]);
    let mut outside = Sink::default();
    let error =
        block_on(backend.read(region(FLASH as u64 - 16, 32), &mut outside, &mut ())).unwrap_err();
    assert!(matches!(error, Error::ReadOutsideFlash { .. }));
    assert_eq!(error.class(), ErrorClass::Input);
    assert!(outside.chunks.is_empty());
}
#[test]
fn atmel_read_protection_refuses_a_read_before_erase() {
    let simulator = FlipSimulator::new(FlipConfiguration::atmega16u2_atmel());
    let mut backend = connect_with(&simulator, 0);
    let mut sink = Sink::default();
    let error = block_on(backend.read(application(), &mut sink, &mut ())).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device);
    let text = error.to_string();
    assert!(text.contains("0x0"), "{text}");
    assert!(text.contains("errSTALLEDPKT"), "{text}");
    assert!(text.contains("read protection"), "{text}");
    let bytes = data(128);
    let image = segment(&bytes);
    block_on(backend.erase(application(), &mut ())).unwrap();
    block_on(backend.write(&[image], &mut ())).unwrap();
    block_on(backend.verify(&[image], &mut ())).unwrap();
    assert_eq!(&simulator.flash()[..128], bytes.as_slice());
    assert_eq!(chip_erases(&simulator), 1);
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
    let error = block_on(backend.verify(&[segment(&bytes)], &mut ())).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device);
    let text = error.to_string();
    assert!(text.contains("0x0"), "{text}");
    assert!(text.contains("errSTALLEDPKT"), "{text}");
    assert!(text.contains("read protection"), "{text}");
}
#[test]
fn an_erase_request_marks_the_connection_for_a_failure_without_reset() {
    let simulator = simulator_with(FlipFault::Fail {
        target: FlipTarget::Erase,
        status: 0x04,
    });
    let mut backend = connect(&simulator);
    assert!(backend.starts_after_failure());
    let error = block_on(Backend::erase(&mut backend, application(), &mut ())).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device);
    assert!(!backend.starts_after_failure());
    block_on(backend.connect()).unwrap();
    assert!(backend.starts_after_failure());
}
#[test]
fn reset_to_application_leaves_the_bus_and_returns_not_connected() {
    let simulator = simulator();
    let mut backend = connect(&simulator);
    block_on(Backend::reset_to_application(&mut backend)).unwrap();
    assert!(simulator.application_started());
    assert!(!simulator.is_on_bus());
    let operations = simulator.operations();
    for expected in [
        FlipOperation::Download {
            block: 0,
            data: vec![0x04, 0x03, 0x01, 0x00, 0x00],
        },
        FlipOperation::Download {
            block: 1,
            data: Vec::new(),
        },
    ] {
        assert!(operations.contains(&expected), "{expected:?}");
    }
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
    let simulator = simulator_with(FlipFault::LeaveOnStart);
    let mut backend = connect(&simulator);
    block_on(backend.reset_to_application()).unwrap();
    assert!(simulator.application_started());
    assert!(!simulator.is_on_bus());
    let simulator = simulator_with(FlipFault::StartStalls);
    let mut backend = connect(&simulator);
    let error = block_on(backend.reset_to_application()).unwrap_err();
    assert!(
        matches!(
            error,
            Error::Transport {
                error: TransportError::Stall,
                ..
            }
        ),
        "{error:?}"
    );
    assert!(!simulator.application_started());
    assert!(simulator.is_on_bus());
}
