use super::*;
use alloc::vec;
use nanoflash_layout::transport::{
    DeviceFilter, InterfaceFilter, Recipient, RequestKind, UsbFilter,
};
use pollster::block_on;

const TIMEOUT: Duration = Duration::from_secs(1);

const fn class(request: u8, value: u16) -> ControlRequest {
    ControlRequest {
        kind: RequestKind::Class,
        recipient: Recipient::Interface,
        request,
        value,
        index: 0,
    }
}

async fn status(device: &mut SimulatedDevice) -> Result<[u8; 6], TransportError> {
    let mut buffer = [0u8; 6];
    let length = device.control_in(class(3, 0), &mut buffer, TIMEOUT).await?;
    assert_eq!(length, 6);
    Ok(buffer)
}

/// Asks for the status until the state is `state`, sleeping as the device asks.
async fn wait_for(device: &mut SimulatedDevice, state: u8) -> [u8; 6] {
    for _ in 0..100 {
        let answer = status(device).await.unwrap();
        if answer[4] == state {
            return answer;
        }
        let poll = u64::from(answer[1]) | u64::from(answer[2]) << 8 | u64::from(answer[3]) << 16;
        device.sleep(Duration::from_millis(poll)).await;
    }
    panic!("the state {state} did not come");
}

/// Downloads `image` in blocks of the transfer size and ends the download.
async fn download(device: &mut SimulatedDevice, image: &[u8], transfer_size: usize) {
    for (block, chunk) in image.chunks(transfer_size).enumerate() {
        let block = u16::try_from(block).unwrap();
        device
            .control_out(class(1, block), chunk, TIMEOUT)
            .await
            .unwrap();
        wait_for(device, 5).await;
    }
    device.control_out(class(1, 0), &[], TIMEOUT).await.unwrap();
}

fn image() -> Vec<u8> {
    (0..200u8).collect()
}

#[test]
fn a_device_in_the_dfu_mode_shows_its_descriptors() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1());
    let mut device = simulator.device();
    assert_eq!(device.identity().vendor, 0x1209);
    let get = |kind: u8, index: u8| ControlRequest {
        kind: RequestKind::Standard,
        recipient: Recipient::Device,
        request: 6,
        value: u16::from(kind) << 8 | u16::from(index),
        index: 0,
    };
    block_on(async {
        let mut header = [0u8; 9];
        device
            .control_in(get(2, 0), &mut header, TIMEOUT)
            .await
            .unwrap();
        let total = usize::from(u16::from_le_bytes([header[2], header[3]]));
        // The header, one interface descriptor and the functional descriptor.
        assert_eq!(total, 9 + 9 + 9);
        let mut all = vec![0u8; total];
        assert_eq!(
            device
                .control_in(get(2, 0), &mut all, TIMEOUT)
                .await
                .unwrap(),
            total
        );
        assert_eq!(&all[9..18], &[9, 4, 0, 0, 0, 0xfe, 1, 2, 4]);
        // `bmAttributes`, `wDetachTimeOut` (1000), `wTransferSize` (64) and `bcdDFUVersion`.
        assert_eq!(
            &all[18..],
            &[9, 0x21, 0x07, 0xe8, 0x03, 0x40, 0x00, 0x10, 0x01]
        );
        // String 0 lists the language, string 4 names the alternate setting.
        let mut language = [0u8; 4];
        device
            .control_in(get(3, 0), &mut language, TIMEOUT)
            .await
            .unwrap();
        assert_eq!(language, [4, 3, 0x09, 0x04]);
        let mut name = [0u8; 255];
        let length = device
            .control_in(get(3, 4), &mut name, TIMEOUT)
            .await
            .unwrap();
        assert_eq!(usize::from(name[0]), length);
        let text: Vec<u16> = name[2..length]
            .chunks(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        assert_eq!(String::from_utf16(&text).unwrap(), "Firmware");
        // A string that the device does not have stalls, and a long length is refused.
        assert_eq!(
            device.control_in(get(3, 9), &mut name, TIMEOUT).await,
            Err(TransportError::Stall)
        );
        let mut long = vec![0u8; 70000];
        assert!(matches!(
            device.control_in(get(2, 0), &mut long, TIMEOUT).await,
            Err(TransportError::Io { .. })
        ));
    });
}

#[test]
fn a_download_is_manifested_and_the_device_goes_back_to_idle() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1());
    let mut device = simulator.device();
    block_on(async {
        assert_eq!(status(&mut device).await.unwrap()[4], 2);
        download(&mut device, &image(), 64).await;
        // The manifestation takes 50 ms: the first status says "sync", then "busy".
        let answer = status(&mut device).await.unwrap();
        assert_eq!((answer[0], answer[4]), (0, 7));
        assert_eq!(u32::from(answer[1]), 50);
        // Asked again before the time passed, the device is busy still.
        assert_eq!(status(&mut device).await.unwrap()[4], 7);
        device.sleep(Duration::from_millis(50)).await;
        // A manifestation tolerant device goes back to `dfuIDLE`.
        assert_eq!(status(&mut device).await.unwrap()[4], 2);
    });
    assert!(simulator.is_in_dfu_mode());
    let flash = simulator.flash();
    assert_eq!(&flash[..200], image().as_slice());
    assert!(flash[200..].iter().all(|byte| *byte == 0xff));
    assert_eq!(simulator.state(), 2);
}

#[test]
fn a_device_that_is_not_tolerant_waits_for_a_reset_and_starts_the_application() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1().with_attributes(0x03));
    let mut device = simulator.device();
    block_on(async {
        download(&mut device, &image(), 64).await;
        wait_for(&mut device, 8).await;
        assert!(!simulator.application_started());
        device.reset().await.unwrap();
    });
    assert!(simulator.application_started());
    assert!(!simulator.is_in_dfu_mode());
    assert_eq!(&simulator.flash()[..200], image().as_slice());
    // The handle of the device that went away fails.
    assert_eq!(
        block_on(status(&mut device)).unwrap_err(),
        TransportError::Disconnected
    );
}

#[test]
fn an_upload_gives_the_memory_in_blocks_and_ends_with_a_short_block() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1().with_transfer_size(4096));
    let mut device = simulator.device();
    block_on(async {
        download(&mut device, &image(), 4096).await;
        wait_for(&mut device, 2).await;
        let mut buffer = vec![0u8; 4096];
        let mut memory: Vec<u8> = Vec::new();
        for block in 0..8u16 {
            let length = device
                .control_in(class(2, block), &mut buffer, TIMEOUT)
                .await
                .unwrap();
            memory.extend(&buffer[..length]);
            if length < buffer.len() {
                break;
            }
        }
        // The memory has 16 KiB: four full blocks, then an empty one that ends the upload.
        assert_eq!(memory.len(), 16 * 1024);
        assert_eq!(&memory[..200], image().as_slice());
        assert_eq!(status(&mut device).await.unwrap()[4], 2);
    });
}

#[test]
fn blocks_that_are_out_of_order_are_an_error() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1());
    let mut device = simulator.device();
    block_on(async {
        // Block 1 comes first.
        device
            .control_out(class(1, 1), &[0u8; 64], TIMEOUT)
            .await
            .unwrap();
        let answer = wait_for(&mut device, 10).await;
        assert_eq!(answer[0], 0x08);
        device.control_out(class(4, 0), &[], TIMEOUT).await.unwrap();
        assert_eq!(status(&mut device).await.unwrap()[..1], [0]);
        // A block that is longer than the transfer size, and a download in the idle state
        // that ends at once.
        assert_eq!(
            device.control_out(class(1, 0), &[0u8; 65], TIMEOUT).await,
            Err(TransportError::Stall)
        );
        assert_eq!(status(&mut device).await.unwrap()[..5], [0x0f, 0, 0, 0, 10]);
    });
}

#[test]
fn a_stall_puts_the_device_in_the_error_state_until_the_status_is_cleared() {
    let simulator =
        DfuSimulator::new(DfuConfiguration::dfu_1_1().with_fault(Fault::Stall { request: 1 }));
    let mut device = simulator.device();
    block_on(async {
        assert_eq!(
            device.control_out(class(1, 0), &[1, 2, 3], TIMEOUT).await,
            Err(TransportError::Stall)
        );
        assert_eq!(status(&mut device).await.unwrap()[4], 10);
        device.control_out(class(4, 0), &[], TIMEOUT).await.unwrap();
        assert_eq!(status(&mut device).await.unwrap()[4], 2);
        // The fault fires once.
        device
            .control_out(class(1, 0), &[1, 2, 3], TIMEOUT)
            .await
            .unwrap();
    });
}

#[test]
fn the_abort_request_ends_a_download_and_an_upload() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1());
    let mut device = simulator.device();
    block_on(async {
        device
            .control_out(class(1, 0), &[1, 2, 3], TIMEOUT)
            .await
            .unwrap();
        wait_for(&mut device, 5).await;
        device.control_out(class(6, 0), &[], TIMEOUT).await.unwrap();
        assert_eq!(status(&mut device).await.unwrap()[4], 2);
        let mut buffer = [0u8; 64];
        device
            .control_in(class(2, 0), &mut buffer, TIMEOUT)
            .await
            .unwrap();
        assert_eq!(status(&mut device).await.unwrap()[4], 9);
        device.control_out(class(6, 0), &[], TIMEOUT).await.unwrap();
        assert_eq!(status(&mut device).await.unwrap()[4], 2);
        // `DFU_GETSTATE` answers one byte.
        let mut state = [0u8; 1];
        device
            .control_in(class(5, 0), &mut state, TIMEOUT)
            .await
            .unwrap();
        assert_eq!(state, [2]);
    });
}

#[test]
fn a_device_that_stays_busy_never_ends_its_write() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1().with_fault(Fault::StayBusy));
    let mut device = simulator.device();
    block_on(async {
        device
            .control_out(class(1, 0), &[1], TIMEOUT)
            .await
            .unwrap();
        for _ in 0..20 {
            assert_eq!(status(&mut device).await.unwrap()[4], 4);
            device.sleep(Duration::from_secs(10)).await;
        }
    });
    assert_eq!(simulator.elapsed(), Duration::from_secs(200));
}

#[test]
fn the_largest_poll_timeout_is_what_the_busy_device_says() {
    let simulator =
        DfuSimulator::new(DfuConfiguration::dfu_1_1().with_fault(Fault::PollTimeout(0xff_ffff)));
    let mut device = simulator.device();
    block_on(async {
        device
            .control_out(class(1, 0), &[1], TIMEOUT)
            .await
            .unwrap();
        let answer = status(&mut device).await.unwrap();
        assert_eq!(&answer[1..4], &[0xff, 0xff, 0xff]);
        // The write takes 5 ms: after that the device is ready, whatever it said.
        device.sleep(Duration::from_millis(5)).await;
        assert_eq!(status(&mut device).await.unwrap()[4], 5);
    });
}

#[test]
fn a_short_answer_to_the_status_request_has_five_bytes() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1().with_fault(Fault::ShortStatus));
    let mut device = simulator.device();
    let mut buffer = [0u8; 6];
    let length = block_on(device.control_in(class(3, 0), &mut buffer, TIMEOUT)).unwrap();
    assert_eq!(length, 5);
}

#[test]
fn a_device_that_leaves_during_the_manifestation_fails_the_status_request() {
    let simulator =
        DfuSimulator::new(DfuConfiguration::dfu_1_1().with_fault(Fault::LeaveDuringManifestation));
    let mut device = simulator.device();
    block_on(async {
        download(&mut device, &image(), 64).await;
        assert_eq!(status(&mut device).await.unwrap()[4], 7);
        device.sleep(Duration::from_millis(50)).await;
        assert_eq!(
            status(&mut device).await.unwrap_err(),
            TransportError::Disconnected
        );
    });
    assert!(simulator.application_started());
    assert_eq!(&simulator.flash()[..200], image().as_slice());
}

fn dfu_filter() -> UsbFilter {
    UsbFilter::new(DeviceFilter {
        vendor: 0x1209,
        product: None,
        serial_number: None,
    })
    .with_interface(InterfaceFilter::new(0xfe).with_subclass(1).with_protocol(2))
}

#[test]
fn a_detach_with_bit_will_detach_makes_the_device_appear_in_the_dfu_mode() {
    let simulator = DfuSimulator::new(
        DfuConfiguration::dfu_1_1()
            .in_runtime_mode()
            .with_attributes(0x0f),
    );
    let mut provider = simulator.provider();
    let mut runtime = simulator.device();
    assert_eq!(runtime.identity().product, 0x0001);
    block_on(async {
        // The DFU mode is not on the bus yet.
        assert!(matches!(
            provider.open(&dfu_filter(), TIMEOUT).await,
            Err(TransportError::NotFound { .. })
        ));
        assert_eq!(status(&mut runtime).await.unwrap()[4], 0);
        runtime
            .control_out(class(0, 1000), &[], TIMEOUT)
            .await
            .unwrap();
        // The old handle failed, and the provider opens the new device.
        assert_eq!(
            status(&mut runtime).await.unwrap_err(),
            TransportError::Disconnected
        );
        let mut dfu = provider.open(&dfu_filter(), TIMEOUT).await.unwrap();
        assert_eq!(dfu.identity().product, 0x0002);
        assert_eq!(status(&mut dfu).await.unwrap()[4], 2);
    });
    assert_eq!(
        simulator.operations()[..2],
        [Operation::Status, Operation::Detach { timeout: 1000 }]
    );
}

#[test]
fn a_detach_without_bit_will_detach_waits_for_a_bus_reset() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1().in_runtime_mode());
    let mut provider = simulator.provider();
    let mut runtime = simulator.device();
    block_on(async {
        runtime
            .control_out(class(0, 1000), &[], TIMEOUT)
            .await
            .unwrap();
        assert_eq!(status(&mut runtime).await.unwrap()[4], 1);
        assert!(provider.open(&dfu_filter(), TIMEOUT).await.is_err());
        runtime.reset().await.unwrap();
        provider.open(&dfu_filter(), TIMEOUT).await.unwrap();
    });
    assert!(simulator.is_in_dfu_mode());
}

#[test]
fn a_device_that_gets_no_bus_reset_in_time_goes_back_to_the_application() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1().in_runtime_mode());
    let mut runtime = simulator.device();
    block_on(async {
        runtime
            .control_out(class(0, 100), &[], TIMEOUT)
            .await
            .unwrap();
        runtime.sleep(Duration::from_millis(101)).await;
        assert_eq!(status(&mut runtime).await.unwrap()[4], 0);
        // A reset now does not start the DFU mode.
        runtime.reset().await.unwrap();
    });
    assert!(!simulator.is_in_dfu_mode());
}

#[test]
fn a_reset_can_be_unsupported_and_the_dfu_mode_can_be_missing() {
    let simulator = DfuSimulator::new(
        DfuConfiguration::dfu_1_1()
            .in_runtime_mode()
            .without_reset(),
    );
    let mut runtime = simulator.device();
    block_on(async {
        runtime
            .control_out(class(0, 1000), &[], TIMEOUT)
            .await
            .unwrap();
        assert!(matches!(
            runtime.reset().await,
            Err(TransportError::Io { .. })
        ));
    });
    let simulator = DfuSimulator::new(
        DfuConfiguration::dfu_1_1()
            .in_runtime_mode()
            .with_attributes(0x0f)
            .with_fault(Fault::NeverReappears),
    );
    let mut runtime = simulator.device();
    let mut provider = simulator.provider();
    block_on(async {
        runtime
            .control_out(class(0, 1000), &[], TIMEOUT)
            .await
            .unwrap();
        assert!(matches!(
            provider.open(&dfu_filter(), TIMEOUT).await,
            Err(TransportError::NotFound { .. })
        ));
    });
}

#[test]
fn the_runtime_interface_has_no_download() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1().in_runtime_mode());
    let mut runtime = simulator.device();
    block_on(async {
        assert_eq!(
            runtime.control_out(class(1, 0), &[1], TIMEOUT).await,
            Err(TransportError::Stall)
        );
        // The stall does not change the state of an application.
        assert_eq!(status(&mut runtime).await.unwrap()[4], 0);
    });
}

#[test]
fn the_alternate_setting_must_exist() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1());
    let mut device = simulator.device();
    block_on(async {
        device.select_interface(0, 0).await.unwrap();
        assert!(device.select_interface(0, 1).await.is_err());
        assert!(device.select_interface(1, 0).await.is_err());
    });
    assert_eq!(
        simulator.operations(),
        [Operation::Select {
            interface: 0,
            alternate: 0
        }]
    );
}
