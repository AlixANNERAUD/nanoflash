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
fn a_tolerant_device_starts_the_new_firmware_at_a_bus_reset() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1());
    let mut device = simulator.device();
    block_on(async {
        download(&mut device, &image(), 64).await;
        wait_for(&mut device, 2).await;
        assert!(!simulator.application_started());
        device.reset().await.unwrap();
    });
    assert!(simulator.application_started());
    assert_eq!(&simulator.flash()[..200], image().as_slice());
}

#[test]
fn a_bus_reset_before_a_manifestation_keeps_the_device_in_the_dfu_mode() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1());
    let mut device = simulator.device();
    block_on(device.reset()).unwrap();
    assert!(!simulator.application_started());
    assert!(simulator.is_in_dfu_mode());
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

// The tests of DfuSe.

fn stm32() -> (DfuSimulator, SimulatedDevice) {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let device = simulator.device();
    (simulator, device)
}

/// Asks for the status until the device ends its work: it is idle, or it reports an error.
async fn complete(device: &mut SimulatedDevice) -> [u8; 6] {
    for _ in 0..100 {
        let answer = status(device).await.unwrap();
        if answer[4] == 5 || answer[4] == 10 {
            return answer;
        }
        let poll = u64::from(answer[1]) | u64::from(answer[2]) << 8 | u64::from(answer[3]) << 16;
        device.sleep(Duration::from_millis(poll)).await;
    }
    panic!("the device did not end its work");
}

/// Sends a DfuSe command and waits for its end. It returns the last status.
async fn command(device: &mut SimulatedDevice, bytes: &[u8]) -> [u8; 6] {
    device
        .control_out(class(1, 0), bytes, TIMEOUT)
        .await
        .unwrap();
    complete(device).await
}

async fn clear_status(device: &mut SimulatedDevice) {
    device.control_out(class(4, 0), &[], TIMEOUT).await.unwrap();
}

fn address_command(code: u8, address: u32) -> [u8; 5] {
    let bytes = address.to_le_bytes();
    [code, bytes[0], bytes[1], bytes[2], bytes[3]]
}

async fn write_block(device: &mut SimulatedDevice, block: u16, data: &[u8]) -> [u8; 6] {
    device
        .control_out(class(1, block), data, TIMEOUT)
        .await
        .unwrap();
    complete(device).await
}

#[test]
fn an_stm32_gives_one_layout_string_for_each_memory() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut device = simulator.device();
    assert_eq!(device.identity().vendor, 0x0483);
    assert_eq!(device.identity().product, 0xdf11);
    let mut name = [0u8; 255];
    let get = |index: u8| ControlRequest {
        kind: RequestKind::Standard,
        recipient: Recipient::Device,
        request: 6,
        value: 0x0300 | u16::from(index),
        index: 0x0409,
    };
    let mut strings = Vec::new();
    for index in 4..8 {
        let length = block_on(device.control_in(get(index), &mut name, TIMEOUT)).unwrap();
        let units: Vec<u16> = name[2..length]
            .chunks(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        strings.push(String::from_utf16(&units).unwrap());
    }
    assert_eq!(
        strings,
        [
            "@Internal Flash  /0x08000000/04*016Kg,01*064Kg,03*128Kg",
            "@Option Bytes  /0x1FFFC000/01*016 e",
            "@OTP Memory  /0x1FFF7800/01*512 e,01*016 e",
            "@Device Feature  /0xFFFF0000/01*004 e",
        ]
    );
    assert_eq!(simulator.memory(0).len(), 512 * 1024);
    assert_eq!(simulator.memory(1).len(), 16);
    assert!(simulator.memory(4).is_empty());
}

#[test]
fn erases_writes_and_reads_back_over_dfuse() {
    let (simulator, mut device) = stm32();
    let data: Vec<u8> = (0..2048u32).map(|value| (value % 251) as u8).collect();
    block_on(async {
        assert_eq!(
            command(&mut device, &address_command(0x21, 0x0800_0000)).await[4],
            5
        );
        assert_eq!(
            command(&mut device, &address_command(0x41, 0x0800_0000)).await[4],
            5
        );
        // Block 2 is at the pointer, block 3 follows it by one transfer.
        assert_eq!(write_block(&mut device, 2, &data).await[4], 5);
        assert_eq!(write_block(&mut device, 3, &data).await[4], 5);
        // The read-back: set the pointer, abort to `dfuIDLE`, then upload from block 2.
        command(&mut device, &address_command(0x21, 0x0800_0000)).await;
        device.control_out(class(6, 0), &[], TIMEOUT).await.unwrap();
        let mut buffer = vec![0u8; 2048];
        for block in [2u16, 3] {
            let length = device
                .control_in(class(2, block), &mut buffer, TIMEOUT)
                .await
                .unwrap();
            assert_eq!(&buffer[..length], data.as_slice());
        }
        assert_eq!(status(&mut device).await.unwrap()[4], 9);
    });
    assert_eq!(&simulator.flash()[..2048], data.as_slice());
    assert_eq!(&simulator.flash()[2048..4096], data.as_slice());
    assert_eq!(simulator.flash()[4096], 0xff);
    assert_eq!(simulator.pointer(), 0x0800_0000);
    let operations = simulator.operations();
    assert!(operations.contains(&Operation::Erase(0x0800_0000)));
    assert!(operations.contains(&Operation::Write {
        address: 0x0800_0800,
        length: 2048
    }));
}

#[test]
fn the_address_of_a_block_uses_the_length_of_the_request() {
    // AN3156: the address is `(block - 2) * length + pointer`. A short block 3 does not land at
    // the end of block 2, and a host that sends it that way writes at the wrong address.
    let (simulator, mut device) = stm32();
    let data: Vec<u8> = (0..3000u32).map(|value| (value % 251) as u8).collect();
    block_on(async {
        command(&mut device, &address_command(0x21, 0x0800_0000)).await;
        command(&mut device, &address_command(0x41, 0x0800_0000)).await;
        assert_eq!(write_block(&mut device, 2, &data[..2048]).await[4], 5);
        // 952 bytes as block 3: the address is pointer + 952, not pointer + 2048.
        let answer = write_block(&mut device, 3, &data[2048..]).await;
        assert_eq!((answer[0], answer[4]), (0x07, 10));
    });
    assert!(simulator.operations().contains(&Operation::Write {
        address: 0x0800_0000 + 952,
        length: 952
    }));
}

#[test]
fn a_device_can_address_a_block_by_the_transfer_size() {
    // The short block 3 lands after block 2, as dfu-core and dfu-util on some devices expect.
    let simulator =
        DfuSimulator::new(DfuConfiguration::stm32f411().with_fault(Fault::AddressByTransferSize));
    let mut device = simulator.device();
    let data: Vec<u8> = (0..3000u32).map(|value| (value % 251) as u8).collect();
    block_on(async {
        command(&mut device, &address_command(0x21, 0x0800_0000)).await;
        command(&mut device, &address_command(0x41, 0x0800_0000)).await;
        assert_eq!(write_block(&mut device, 2, &data[..2048]).await[4], 5);
        assert_eq!(write_block(&mut device, 3, &data[2048..]).await[4], 5);
    });
    assert_eq!(&simulator.flash()[..3000], data.as_slice());
}

#[test]
fn a_bus_reset_during_the_manifestation_ends_it_first() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1().with_attributes(0x03));
    let mut device = simulator.device();
    block_on(async {
        device
            .control_out(class(1, 0), &[7; 64], TIMEOUT)
            .await
            .unwrap();
        status(&mut device).await.unwrap();
        device.sleep(Duration::from_millis(10)).await;
        status(&mut device).await.unwrap();
        // The empty block, and a status request that shows dfuMANIFEST.
        device.control_out(class(1, 1), &[], TIMEOUT).await.unwrap();
        assert_eq!(status(&mut device).await.unwrap()[4], 7);
        device.reset().await.unwrap();
    });
    assert!(simulator.flash()[..64].iter().all(|byte| *byte == 7));
    assert!(simulator.application_started());
}

#[test]
fn a_short_block_goes_to_the_pointer_as_block_2() {
    let (simulator, mut device) = stm32();
    let data: Vec<u8> = (0..952u32).map(|value| (value % 251) as u8).collect();
    block_on(async {
        command(&mut device, &address_command(0x41, 0x0800_0000)).await;
        command(&mut device, &address_command(0x21, 0x0800_0800)).await;
        assert_eq!(write_block(&mut device, 2, &data).await[4], 5);
    });
    assert_eq!(&simulator.flash()[0x800..0x800 + 952], data.as_slice());
}

#[test]
fn a_block_of_data_has_2_to_2048_bytes() {
    let (_, mut device) = stm32();
    block_on(async {
        command(&mut device, &address_command(0x21, 0x0800_0000)).await;
        for length in [1usize, 2049] {
            let result = device
                .control_out(class(1, 2), &vec![0xaa; length], TIMEOUT)
                .await;
            assert_eq!(result, Err(TransportError::Stall));
            device.control_out(class(4, 0), &[], TIMEOUT).await.unwrap();
        }
        let mut buffer = [0u8; 1];
        command(&mut device, &address_command(0x21, 0x0800_0000)).await;
        device.control_out(class(6, 0), &[], TIMEOUT).await.unwrap();
        let result = device.control_in(class(2, 2), &mut buffer, TIMEOUT).await;
        assert_eq!(result, Err(TransportError::Stall));
    });
}

#[test]
fn a_write_to_a_page_that_was_not_erased_fails_the_verification() {
    let (simulator, mut device) = stm32();
    block_on(async {
        command(&mut device, &address_command(0x21, 0x0800_0000)).await;
        command(&mut device, &address_command(0x41, 0x0800_0000)).await;
        assert_eq!(write_block(&mut device, 2, &[0xf0; 16]).await[0], 0);
        // A byte cannot go from 0xf0 to 0x0f without an erase: bits only clear.
        let answer = write_block(&mut device, 2, &[0x0f; 16]).await;
        assert_eq!((answer[0], answer[4]), (0x07, 10));
    });
    assert_eq!(&simulator.flash()[..16], &[0x00; 16]);
}

#[test]
fn an_erase_takes_time_in_proportion_to_the_page() {
    let (simulator, mut device) = stm32();
    block_on(async {
        // The page of 128 KiB at 0x08020000 takes 8 ms for each KiB.
        device
            .control_out(class(1, 0), &address_command(0x41, 0x0802_0000), TIMEOUT)
            .await
            .unwrap();
        let answer = status(&mut device).await.unwrap();
        assert_eq!(answer[4], 4);
        assert_eq!(u32::from(answer[1]) | u32::from(answer[2]) << 8, 1024);
        // The device is busy until the time passed.
        device.sleep(Duration::from_millis(1023)).await;
        assert_eq!(status(&mut device).await.unwrap()[4], 4);
        device.sleep(Duration::from_millis(1)).await;
        assert_eq!(status(&mut device).await.unwrap()[4], 5);
    });
    assert_eq!(simulator.elapsed(), Duration::from_millis(1024));
}

#[test]
fn a_command_with_a_bad_address_is_an_error() {
    let (_, mut device) = stm32();
    block_on(async {
        // An address outside the memory.
        assert_eq!(
            command(&mut device, &address_command(0x21, 0x2000_0000)).await[0],
            0x01
        );
        device.control_out(class(4, 0), &[], TIMEOUT).await.unwrap();
        assert_eq!(
            command(&mut device, &address_command(0x41, 0x0900_0000)).await[0],
            0x01
        );
        device.control_out(class(4, 0), &[], TIMEOUT).await.unwrap();
        // A write that ends after the memory: the flash ends at 0x08080000.
        command(&mut device, &address_command(0x21, 0x0807_f800)).await;
        assert_eq!(write_block(&mut device, 3, &[0; 2048]).await[0], 0x01);
        device.control_out(class(4, 0), &[], TIMEOUT).await.unwrap();
        // A command that DfuSe does not have, and a block 1: the request stalls, and the device
        // reports errSTALLEDPKT.
        assert_eq!(
            device.control_out(class(1, 0), &[0x55], TIMEOUT).await,
            Err(TransportError::Stall)
        );
        assert_eq!(status(&mut device).await.unwrap()[0], 0x0f);
        device.control_out(class(4, 0), &[], TIMEOUT).await.unwrap();
        assert_eq!(
            device.control_out(class(1, 1), &[0x21; 5], TIMEOUT).await,
            Err(TransportError::Stall)
        );
        assert_eq!(status(&mut device).await.unwrap()[0], 0x0f);
        device.control_out(class(4, 0), &[], TIMEOUT).await.unwrap();
        // The leave command is accepted from dfuIDLE.
        device.control_out(class(1, 0), &[], TIMEOUT).await.unwrap();
    });
}

#[test]
fn a_page_that_cannot_be_erased_or_written_is_refused() {
    let (_, mut device) = stm32();
    block_on(async {
        // The option bytes can be read and written, not erased.
        device.select_interface(0, 1).await.unwrap();
        assert_eq!(
            command(&mut device, &address_command(0x21, 0x1fff_c000)).await[4],
            5
        );
        assert_eq!(
            command(&mut device, &address_command(0x41, 0x1fff_c000)).await[0],
            0x01
        );
        device.control_out(class(4, 0), &[], TIMEOUT).await.unwrap();
        assert_eq!(write_block(&mut device, 2, &[0xaa; 4]).await[0], 0);
        // The flash is not in this memory.
        assert_eq!(
            command(&mut device, &address_command(0x21, 0x0800_0000)).await[0],
            0x01
        );
    });
}

#[test]
fn an_upload_gives_the_commands_and_stops_at_the_end_of_a_page() {
    let (_, mut device) = stm32();
    block_on(async {
        let mut buffer = [0u8; 16];
        let length = device
            .control_in(class(2, 0), &mut buffer, TIMEOUT)
            .await
            .unwrap();
        assert_eq!(&buffer[..length], &[0x00, 0x21, 0x41, 0x92]);
        device.control_out(class(6, 0), &[], TIMEOUT).await.unwrap();
        // The last 1 KiB of the page of 16 KiB at 0x08000000 comes in blocks of 2048 bytes, and
        // the block that goes past the page is cut short.
        command(&mut device, &address_command(0x21, 0x0800_3c00)).await;
        device.control_out(class(6, 0), &[], TIMEOUT).await.unwrap();
        let mut block = vec![0u8; 2048];
        assert_eq!(
            device
                .control_in(class(2, 2), &mut block, TIMEOUT)
                .await
                .unwrap(),
            1024
        );
    });
}

#[test]
fn the_leave_command_starts_the_application_at_the_pointer() {
    let (simulator, mut device) = stm32();
    block_on(async {
        command(&mut device, &address_command(0x21, 0x0800_0000)).await;
        device.control_out(class(1, 0), &[], TIMEOUT).await.unwrap();
        // The status request after the leave command fails: the device left.
        assert_eq!(
            status(&mut device).await.unwrap_err(),
            TransportError::Disconnected
        );
    });
    assert!(simulator.application_started());
    assert!(!simulator.is_in_dfu_mode());
    assert_eq!(
        *simulator.operations().last().unwrap(),
        Operation::Leave {
            address: 0x0800_0000
        }
    );
}

#[test]
fn a_device_can_answer_before_it_leaves() {
    let simulator =
        DfuSimulator::new(DfuConfiguration::stm32f411().with_fault(Fault::AnswerBeforeLeaving));
    let mut device = simulator.device();
    block_on(async {
        command(&mut device, &address_command(0x21, 0x0800_0000)).await;
        device.control_out(class(1, 0), &[], TIMEOUT).await.unwrap();
        assert_eq!(status(&mut device).await.unwrap()[4], 7);
    });
    assert!(simulator.application_started());
}

#[test]
fn a_counting_fault_does_not_hide_a_later_failure_of_the_same_kind() {
    // The first fault waits for two good erases. The second one fails the next erase.
    let simulator = DfuSimulator::new(
        DfuConfiguration::stm32f411()
            .with_fault(Fault::FailAfter {
                target: Target::Erase,
                successes: 2,
                status: 0x04,
            })
            .with_fault(Fault::Fail {
                target: Target::Erase,
                status: 0x05,
            }),
    );
    let mut device = simulator.device();
    block_on(async {
        // The `Fail` fires at once. The failed erase is not a success for the counting fault.
        assert_eq!(
            command(&mut device, &address_command(0x41, 0x0800_0000)).await[0],
            0x05
        );
        clear_status(&mut device).await;
        // Two good erases, then the counting fault fires.
        for _ in 0..2 {
            assert_eq!(
                command(&mut device, &address_command(0x41, 0x0800_0000)).await[0],
                0
            );
        }
        assert_eq!(
            command(&mut device, &address_command(0x41, 0x0800_0000)).await[0],
            0x04
        );
    });
}

#[test]
fn a_device_that_is_silent_from_the_first_request_in_dfumanifest_starts_at_the_reset() {
    let simulator = DfuSimulator::new(
        DfuConfiguration::dfu_1_1()
            .with_attributes(0x03)
            .with_fault(Fault::SilentInManifestation),
    );
    let mut device = simulator.device();
    block_on(async {
        device
            .control_out(class(1, 0), &[7; 64], TIMEOUT)
            .await
            .unwrap();
        status(&mut device).await.unwrap();
        device.sleep(Duration::from_millis(10)).await;
        status(&mut device).await.unwrap();
        device.control_out(class(1, 1), &[], TIMEOUT).await.unwrap();
        // Every status request times out, also after the time of the manifestation.
        assert!(matches!(
            status(&mut device).await,
            Err(TransportError::Io { .. })
        ));
        device.sleep(Duration::from_secs(1)).await;
        assert!(matches!(
            status(&mut device).await,
            Err(TransportError::Io { .. })
        ));
        device.reset().await.unwrap();
    });
    assert!(simulator.flash()[..64].iter().all(|byte| *byte == 7));
    assert!(simulator.application_started());
}

#[test]
fn a_fault_fails_the_next_operation_of_its_kind_once() {
    let simulator = DfuSimulator::new(
        DfuConfiguration::stm32f411()
            .with_fault(Fault::Fail {
                target: Target::Write,
                status: 0x07,
            })
            .with_fault(Fault::Fail {
                target: Target::Erase,
                status: 0x04,
            })
            .with_fault(Fault::Fail {
                target: Target::SetPointer,
                status: 0x08,
            }),
    );
    let mut device = simulator.device();
    block_on(async {
        assert_eq!(
            command(&mut device, &address_command(0x21, 0x0800_0000)).await[0],
            0x08
        );
        clear_status(&mut device).await;
        assert_eq!(
            command(&mut device, &address_command(0x21, 0x0800_0000)).await[0],
            0
        );
        assert_eq!(
            command(&mut device, &address_command(0x41, 0x0800_0000)).await[0],
            0x04
        );
        clear_status(&mut device).await;
        assert_eq!(
            command(&mut device, &address_command(0x41, 0x0800_0000)).await[0],
            0
        );
        assert_eq!(write_block(&mut device, 2, &[0; 16]).await[0], 0x07);
        clear_status(&mut device).await;
        assert_eq!(write_block(&mut device, 2, &[0; 16]).await[0], 0);
    });
}

#[test]
fn a_protected_device_refuses_reads_writes_and_erases() {
    let simulator =
        DfuSimulator::new(DfuConfiguration::stm32f411().with_fault(Fault::ReadProtected));
    let mut device = simulator.device();
    block_on(async {
        command(&mut device, &address_command(0x21, 0x0800_0000)).await;
        device.control_out(class(6, 0), &[], TIMEOUT).await.unwrap();
        let mut block = vec![0u8; 2048];
        assert_eq!(
            device.control_in(class(2, 2), &mut block, TIMEOUT).await,
            Err(TransportError::Stall)
        );
        // The request stalled, and the status says errVENDOR, not errSTALLEDPKT.
        assert_eq!(status(&mut device).await.unwrap()[0], 0x0b);
        device.control_out(class(4, 0), &[], TIMEOUT).await.unwrap();
        assert_eq!(
            command(&mut device, &address_command(0x41, 0x0800_0000)).await[0],
            0x0b
        );
        device.control_out(class(4, 0), &[], TIMEOUT).await.unwrap();
        assert_eq!(write_block(&mut device, 2, &[0; 16]).await[0], 0x0b);
        device.control_out(class(4, 0), &[], TIMEOUT).await.unwrap();
        // The read unprotect command removes the protection and erases everything.
        assert_eq!(command(&mut device, &[0x92]).await[0], 0);
        assert_eq!(
            command(&mut device, &address_command(0x41, 0x0800_0000)).await[0],
            0
        );
    });
    assert!(simulator.operations().contains(&Operation::ReadUnprotect));
}

#[test]
fn a_write_protected_page_takes_an_erase_and_a_write_and_does_nothing() {
    let simulator = DfuSimulator::new(
        DfuConfiguration::stm32f411().with_fault(Fault::WriteProtected(0x0800_0000)),
    );
    let mut device = simulator.device();
    block_on(async {
        command(&mut device, &address_command(0x21, 0x0800_0000)).await;
        // No error, and the flash does not change.
        assert_eq!(write_block(&mut device, 2, &[0x12; 16]).await[0], 0);
        assert_eq!(
            command(&mut device, &address_command(0x41, 0x0800_0000)).await[0],
            0
        );
        // The next page is not protected.
        command(&mut device, &address_command(0x21, 0x0800_4000)).await;
        assert_eq!(write_block(&mut device, 2, &[0x12; 16]).await[0], 0);
    });
    let flash = simulator.flash();
    assert!(flash[..16].iter().all(|byte| *byte == 0xff));
    assert!(flash[0x4000..0x4010].iter().all(|byte| *byte == 0x12));
}

#[test]
fn a_mass_erase_is_logged() {
    let (simulator, mut device) = stm32();
    block_on(async {
        command(&mut device, &address_command(0x21, 0x0800_0000)).await;
        write_block(&mut device, 2, &[0; 16]).await;
        assert_eq!(command(&mut device, &[0x41]).await[0], 0);
    });
    assert!(simulator.flash().iter().all(|byte| *byte == 0xff));
    assert!(simulator.operations().contains(&Operation::MassErase));
}

#[test]
fn a_layout_string_can_be_hostile() {
    let mut configuration = DfuConfiguration::stm32f411();
    configuration.alternates[0] = AlternateSetting::named("@Flash/0x08000000/99999999999*1Kg");
    let simulator = DfuSimulator::new(configuration);
    let mut device = simulator.device();
    let mut name = [0u8; 255];
    let request = ControlRequest {
        kind: RequestKind::Standard,
        recipient: Recipient::Device,
        request: 6,
        value: 0x0304,
        index: 0x0409,
    };
    let length = block_on(device.control_in(request, &mut name, TIMEOUT)).unwrap();
    assert_eq!(length, 2 + 2 * "@Flash/0x08000000/99999999999*1Kg".len());
    // A setting without a memory map has the plain memory, and no write reaches a page.
    assert_eq!(simulator.memory(0).len(), 16 * 1024);
}

#[test]
fn the_layout_string_of_a_map_is_the_one_of_the_stm32_bootloader() {
    let map = MemoryMap {
        address: 0x0800_0000,
        runs: vec![
            PageRun {
                count: 4,
                size: 16 * 1024,
                attributes: 7,
            },
            PageRun {
                count: 1,
                size: 16,
                attributes: 1,
            },
        ],
    };
    assert_eq!(map.size(), 4 * 16 * 1024 + 16);
    assert_eq!(
        map.layout_string("Flash"),
        "@Flash  /0x08000000/04*016Kg,01*016 a"
    );
}

#[test]
fn a_memory_can_be_loaded_before_the_host_reads_it() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    assert!(simulator.load_memory(0, 4, &[1, 2, 3]));
    assert_eq!(
        &simulator.flash()[..8],
        &[0xff, 0xff, 0xff, 0xff, 1, 2, 3, 0xff]
    );
    // The last byte of the flash fits, one byte more does not, and nothing changes then.
    let size = simulator.flash().len();
    assert!(simulator.load_memory(0, size - 1, &[9]));
    assert!(!simulator.load_memory(0, size - 1, &[9, 9]));
    assert!(!simulator.load_memory(0, usize::MAX, &[9, 9]));
    assert!(!simulator.load_memory(9, 0, &[9]));
    assert_eq!(simulator.flash().last(), Some(&9));
    // The option bytes are another memory.
    assert!(simulator.load_memory(1, 0, &[7]));
    assert_eq!(simulator.memory(1).first(), Some(&7));
}
