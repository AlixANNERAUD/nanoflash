use super::*;
use alloc::vec;
use alloc::vec::Vec;
use nanoflash_layout::transport::{
    ControlRequest, DeviceFilter, InterfaceFilter, Recipient, RequestKind, TransportError,
    UsbDevice, UsbFilter,
};
use pollster::block_on;
const TIMEOUT: Duration = Duration::from_secs(1);
const APP_SIZE: usize = 12 * 1024;
const FLASH_SIZE: usize = 16 * 1024;
fn config() -> FlipConfiguration {
    FlipConfiguration::atmega16u2()
}
fn class(request: u8, value: u16) -> ControlRequest {
    ControlRequest {
        kind: RequestKind::Class,
        recipient: Recipient::Interface,
        request,
        value,
        index: 0,
    }
}
fn filter() -> UsbFilter {
    filter_with_protocol(2)
}
fn filter_with_protocol(protocol: u8) -> UsbFilter {
    UsbFilter::new(DeviceFilter {
        vendor: 0x03eb,
        product: Some(0x2fef),
        serial_number: None,
    })
    .with_interface(
        InterfaceFilter::new(0xfe)
            .with_subclass(1)
            .with_protocol(protocol),
    )
}
async fn descriptor(dev: &mut FlipDevice, value: u16) -> Result<Vec<u8>, TransportError> {
    let request = ControlRequest {
        kind: RequestKind::Standard,
        recipient: Recipient::Device,
        request: 6,
        value,
        index: 0,
    };
    let mut bytes = [0u8; 64];
    let length = dev.control_in(request, &mut bytes, TIMEOUT).await?;
    Ok(bytes[..length].to_vec())
}
async fn download(dev: &mut FlipDevice, block: u16, data: &[u8]) -> Result<(), TransportError> {
    dev.control_out(class(1, block), data, TIMEOUT).await
}
async fn status(dev: &mut FlipDevice) -> Result<[u8; 6], TransportError> {
    let mut bytes = [0u8; 6];
    let length = dev.control_in(class(3, 0), &mut bytes, TIMEOUT).await?;
    assert_eq!(length, 6);
    Ok(bytes)
}
async fn upload(
    dev: &mut FlipDevice,
    block: u16,
    length: usize,
) -> Result<Vec<u8>, TransportError> {
    let mut bytes = vec![0u8; length];
    let got = dev.control_in(class(2, block), &mut bytes, TIMEOUT).await?;
    bytes.truncate(got);
    Ok(bytes)
}
fn display(start: u16, end: u16) -> Vec<u8> {
    let [start_high, start_low] = start.to_be_bytes();
    let [end_high, end_low] = end.to_be_bytes();
    vec![0x03, 0x00, start_high, start_low, end_high, end_low]
}
fn write_frame(start: u16, data: &[u8]) -> Vec<u8> {
    let end = start + u16::try_from(data.len()).expect("a small page") - 1;
    let alignment = usize::from(start % 32);
    let mut frame = vec![0u8; 32 + alignment + data.len() + 16];
    let [start_high, start_low] = start.to_be_bytes();
    let [end_high, end_low] = end.to_be_bytes();
    frame[..6].copy_from_slice(&[0x01, 0x00, start_high, start_low, end_high, end_low]);
    let data_start = 32 + alignment;
    frame[data_start..data_start + data.len()].copy_from_slice(data);
    frame[data_start + data.len()..].copy_from_slice(&[
        0, 0, 0, 0, 0x10, b'D', b'F', b'U', 0x01, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    ]);
    frame
}
async fn read_page(
    dev: &mut FlipDevice,
    start: u16,
    block: u16,
) -> Result<Vec<u8>, TransportError> {
    let end = start.checked_add(127).ok_or(TransportError::Stall)?;
    download(dev, block, &display(start, end)).await?;
    upload(dev, block + 1, 128).await
}
async fn clear_status(dev: &mut FlipDevice) {
    dev.control_out(class(4, 0), &[], TIMEOUT).await.unwrap();
    assert_eq!(status(dev).await.unwrap(), [0, 0, 0, 0, 2, 0]);
}
#[test]
fn the_device_shows_the_descriptors_and_identity_of_the_16u2() {
    let sim = FlipSimulator::new(config());
    let mut provider = sim.provider();
    let mut dev = block_on(provider.open(&filter(), TIMEOUT)).expect("the device opens");
    assert_eq!(dev.identity().vendor, 0x03eb);
    assert_eq!(dev.identity().product, 0x2fef);
    assert_eq!(dev.identity().serial_number, None);
    assert_eq!(
        block_on(descriptor(&mut dev, 0x0100)).unwrap(),
        vec![
            18, 1, 0x10, 0x01, 0, 0, 0, 0x20, 0xeb, 0x03, 0xef, 0x2f, 0, 0, 0, 1, 0, 1
        ]
    );
    assert_eq!(
        block_on(descriptor(&mut dev, 0x0200)).unwrap(),
        vec![
            9, 2, 27, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 0, 0xfe, 1, 2, 0, 9, 0x21, 0x03, 0, 0, 0,
            0x0c, 0, 0x01,
        ]
    );
    assert_eq!(
        block_on(descriptor(&mut dev, 0x0300)).unwrap(),
        [4, 3, 0x09, 0x04]
    );
    assert!(matches!(
        block_on(descriptor(&mut dev, 0x0301)),
        Err(TransportError::Stall)
    ));
}
#[test]
fn the_atmel_configuration_reports_protocol_00_and_blocks_reads_and_writes() {
    let sim = FlipSimulator::new(FlipConfiguration::atmega16u2_atmel());
    assert!(sim.load_flash(0, &[0xaa; 128]));
    let mut provider = sim.provider();
    let mut dev = block_on(provider.open(&filter_with_protocol(0), TIMEOUT)).unwrap();
    assert_eq!(
        block_on(descriptor(&mut dev, 0x0100)).unwrap(),
        vec![
            18, 1, 0x00, 0x01, 0xfe, 0x01, 0x00, 0x20, 0xeb, 0x03, 0xef, 0x2f, 0, 0, 0, 0, 0, 1
        ]
    );
    assert_eq!(
        block_on(descriptor(&mut dev, 0x0200)).unwrap(),
        vec![
            9, 2, 27, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 0, 0xfe, 1, 0, 0, 9, 0x21, 0x03, 0, 0, 0,
            0x0c, 0, 0x01,
        ]
    );
    assert!(matches!(
        block_on(descriptor(&mut dev, 0x0300)),
        Err(TransportError::Stall)
    ));
    let page: Vec<u8> = (0..128).map(|index| (index * 3) as u8).collect();
    block_on(async {
        assert!(matches!(
            download(&mut dev, 0, &display(0, 127)).await,
            Err(TransportError::Stall)
        ));
        assert_eq!(status(&mut dev).await.unwrap(), [0x0f, 0, 0, 0, 10, 0]);
        clear_status(&mut dev).await;
        assert!(matches!(
            download(&mut dev, 1, &write_frame(0, &page)).await,
            Err(TransportError::Stall)
        ));
        assert_eq!(status(&mut dev).await.unwrap(), [0x0f, 0, 0, 0, 10, 0]);
        clear_status(&mut dev).await;
        assert_eq!(&sim.flash()[..128], &[0xaa; 128]);
        download(&mut dev, 2, &[4, 0, 0xff]).await.unwrap();
        assert_eq!(status(&mut dev).await.unwrap(), [9, 10, 0, 0, 4, 0]);
        dev.sleep(Duration::from_millis(10)).await;
        assert_eq!(status(&mut dev).await.unwrap(), [0, 0, 0, 0, 2, 0]);
        download(&mut dev, 3, &write_frame(0, &page)).await.unwrap();
        assert_eq!(read_page(&mut dev, 0, 4).await.unwrap(), page);
        assert_eq!(status(&mut dev).await.unwrap(), [0, 0, 0, 0, 2, 0]);
    });
    assert_eq!(&sim.flash()[..128], page.as_slice());
}
#[test]
fn protection_returns_when_the_device_enters_dfu_mode_again() {
    let sim = FlipSimulator::new(FlipConfiguration::atmega16u2_atmel());
    let mut dev = sim.device();
    block_on(async {
        download(&mut dev, 0, &[4, 0, 0xff]).await.unwrap();
        dev.sleep(Duration::from_millis(10)).await;
        assert_eq!(read_page(&mut dev, 0, 1).await.unwrap(), vec![0xff; 128]);
        download(&mut dev, 2, &[4, 3, 1, 0, 0]).await.unwrap();
        assert!(!sim.application_started());
        assert!(sim.is_on_bus());
        download(&mut dev, 3, &[]).await.unwrap();
    });
    assert!(sim.application_started());
    assert!(!sim.is_on_bus());
    sim.enter_dfu_mode();
    let mut dev = sim.device();
    block_on(async {
        assert!(matches!(
            download(&mut dev, 0, &display(0, 127)).await,
            Err(TransportError::Stall)
        ));
        assert_eq!(status(&mut dev).await.unwrap(), [0x0f, 0, 0, 0, 10, 0]);
        clear_status(&mut dev).await;
        assert!(matches!(
            read_page(&mut dev, 0, 1).await,
            Err(TransportError::Stall)
        ));
        assert_eq!(status(&mut dev).await.unwrap(), [0x0f, 0, 0, 0, 10, 0]);
    });
}
#[test]
fn malformed_requests_and_commands_are_refused() {
    let sim = FlipSimulator::new(config());
    let mut dev = sim.device();
    let standard = |request, recipient, value| ControlRequest {
        kind: RequestKind::Standard,
        recipient,
        request,
        value,
        index: 0,
    };
    let mut buffer = [0u8; 64];
    block_on(async {
        for value in [0x0301, 0x0400] {
            assert!(matches!(
                dev.control_in(standard(6, Recipient::Device, value), &mut buffer, TIMEOUT)
                    .await,
                Err(TransportError::Stall)
            ));
        }
        assert!(matches!(
            dev.control_in(standard(0, Recipient::Device, 0), &mut buffer, TIMEOUT)
                .await,
            Err(TransportError::Stall)
        ));
        assert!(matches!(
            dev.control_in(class(5, 0), &mut buffer, TIMEOUT).await,
            Err(TransportError::Stall)
        ));
        clear_status(&mut dev).await;
        assert!(matches!(
            dev.control_out(class(5, 0), &[], TIMEOUT).await,
            Err(TransportError::Stall)
        ));
        clear_status(&mut dev).await;
        assert!(matches!(
            dev.control_out(standard(1, Recipient::Device, 0), &[], TIMEOUT)
                .await,
            Err(TransportError::Stall)
        ));
        download(&mut dev, 0, &[]).await.unwrap();
        let mutated = write_frame(0, &[0xaa]);
        for data in [
            &[0x09][..],
            &[0x04, 0x00][..],
            &[0x04, 0x00, 0x01][..],
            &[0x03, 0x00, 0x00][..],
            &[0x03, 0x01, 0x00, 0x00, 0x00, 0x7f][..],
            &display(10, 0)[..],
            &display(0, 0)[..],
            &[0x03, 0x00, 0x3f, 0x80, 0x40, 0x00][..],
            &mutated[..],
        ] {
            assert!(
                download(&mut dev, 1, data).await.is_err(),
                "data {data:02x?} must stall"
            );
            assert_eq!(status(&mut dev).await.unwrap(), [0x0f, 0, 0, 0, 10, 0]);
            clear_status(&mut dev).await;
        }
        assert!(matches!(
            dev.select_interface(1, 0).await,
            Err(TransportError::Io { .. })
        ));
        assert!(matches!(
            dev.select_interface(0, 1).await,
            Err(TransportError::Io { .. })
        ));
        dev.select_interface(0, 0).await.unwrap();
        assert!(matches!(
            dev.control_out(class(4, 0), &[], TIMEOUT).await,
            Err(TransportError::Stall)
        ));
        clear_status(&mut dev).await;
        download(&mut dev, 2, &[4, 0, 0xff]).await.unwrap();
        assert!(matches!(
            download(&mut dev, 3, &display(0, 127)).await,
            Err(TransportError::Stall)
        ));
        clear_status(&mut dev).await;
        download(&mut dev, 4, &[4, 0, 0xff]).await.unwrap();
        assert!(matches!(
            upload(&mut dev, 5, 128).await,
            Err(TransportError::Stall)
        ));
        clear_status(&mut dev).await;
        download(&mut dev, 6, &[4, 0, 0xff]).await.unwrap();
        assert!(matches!(
            dev.control_out(class(6, 0), &[], TIMEOUT).await,
            Err(TransportError::Stall)
        ));
        clear_status(&mut dev).await;
    });
}
#[test]
fn read_before_erase_gives_the_flash_pages() {
    let sim = FlipSimulator::new(config());
    let data: Vec<u8> = (0..=255u8).cycle().take(160).collect();
    assert!(sim.load_flash(0, &data));
    let mut dev = sim.device();
    block_on(async {
        assert_eq!(status(&mut dev).await.unwrap(), [0, 0, 0, 0, 2, 0]);
        assert_eq!(read_page(&mut dev, 0, 0).await.unwrap(), data[..128]);
        assert_eq!(status(&mut dev).await.unwrap(), [0, 0, 0, 0, 2, 0]);
        let second = read_page(&mut dev, 0x80, 2).await.unwrap();
        assert_eq!(&second[32..], &[0xff; 96]);
        assert_eq!(&second[..32], &data[128..160]);
        download(&mut dev, 4, &display(0, 0x7f)).await.unwrap();
        assert_eq!(status(&mut dev).await.unwrap(), [0, 0, 0, 0, 9, 0]);
        dev.control_out(class(6, 0), &[], TIMEOUT).await.unwrap();
        assert_eq!(status(&mut dev).await.unwrap(), [0, 0, 0, 0, 2, 0]);
        assert!(matches!(
            upload(&mut dev, 5, 128).await,
            Err(TransportError::Stall)
        ));
    });
    assert!(sim.operations().contains(&FlipOperation::Abort));
}
#[test]
fn chip_erase_clears_only_the_application_region() {
    let sim = FlipSimulator::new(config());
    assert!(sim.load_flash(0, &vec![0xaa; APP_SIZE]));
    assert!(sim.load_flash(APP_SIZE, &vec![0x55; FLASH_SIZE - APP_SIZE]));
    let mut dev = sim.device();
    block_on(async {
        download(&mut dev, 0, &[4, 0, 0xff]).await.unwrap();
        assert_eq!(status(&mut dev).await.unwrap(), [9, 10, 0, 0, 4, 0]);
        dev.sleep(Duration::from_millis(10)).await;
        assert_eq!(status(&mut dev).await.unwrap(), [0, 0, 0, 0, 2, 0]);
    });
    assert_eq!(sim.elapsed(), Duration::from_millis(10));
    let flash = sim.flash();
    assert!(flash[..APP_SIZE].iter().all(|byte| *byte == 0xff));
    assert!(flash[APP_SIZE..].iter().all(|byte| *byte == 0x55));
}
#[test]
fn a_page_write_programs_the_application_and_reads_back() {
    let sim = FlipSimulator::new(config());
    let page: Vec<u8> = (0..128).map(|index| (index * 3) as u8).collect();
    let mut dev = sim.device();
    block_on(async {
        download(&mut dev, 0, &write_frame(0x80, &page))
            .await
            .unwrap();
        assert_eq!(status(&mut dev).await.unwrap(), [0, 0, 0, 0, 5, 0]);
        assert_eq!(read_page(&mut dev, 0x80, 1).await.unwrap(), page);
    });
    let flash = sim.flash();
    assert_eq!(&flash[0x80..0x100], page.as_slice());
    assert!(flash[..0x80].iter().all(|byte| *byte == 0xff));
    assert!(flash[0x100..].iter().all(|byte| *byte == 0xff));
    assert!(sim.load_flash(0x180, &[0x0f; 128]));
    block_on(download(&mut dev, 2, &write_frame(0x180, &[0xf1; 128]))).unwrap();
    assert!(sim.flash()[0x180..0x200].iter().all(|byte| *byte == 0x01));
}
#[test]
fn a_write_rejects_alignment_bounds_and_a_bad_frame() {
    let sim = FlipSimulator::new(config());
    assert!(sim.load_flash(APP_SIZE, &vec![0x55; FLASH_SIZE - APP_SIZE]));
    let page = vec![0xaa; 128];
    let mut dev = sim.device();
    block_on(async {
        download(&mut dev, 0, &write_frame(0x2f80, &page))
            .await
            .unwrap();
        let mut truncated = write_frame(0, &page);
        truncated.pop();
        for (block, frame) in [
            (1, write_frame(0x3000, &page)),
            (2, write_frame(0x40, &page)),
            (3, truncated),
        ] {
            assert!(matches!(
                download(&mut dev, block, &frame).await,
                Err(TransportError::Stall)
            ));
            assert_eq!(status(&mut dev).await.unwrap(), [0x0f, 0, 0, 0, 10, 0]);
            clear_status(&mut dev).await;
        }
    });
    let flash = sim.flash();
    assert_eq!(&flash[0x2f80..APP_SIZE], page.as_slice());
    assert!(flash[..0x2f80].iter().all(|byte| *byte == 0xff));
    assert!(flash[APP_SIZE..].iter().all(|byte| *byte == 0x55));
}
#[test]
fn start_application_takes_an_empty_download_and_dfu_mode_returns() {
    let sim = FlipSimulator::new(config());
    assert!(sim.load_flash(0, &[0x5a]));
    let mut dev = sim.device();
    block_on(download(&mut dev, 0, &[4, 3, 1, 0, 0])).unwrap();
    assert!(!sim.application_started());
    assert!(sim.is_on_bus());
    block_on(download(&mut dev, 1, &[])).unwrap();
    assert!(sim.application_started());
    assert!(!sim.is_on_bus());
    assert!(matches!(
        block_on(download(&mut dev, 2, &[])),
        Err(TransportError::Disconnected)
    ));
    assert!(matches!(
        block_on(status(&mut dev)),
        Err(TransportError::Disconnected)
    ));
    let mut provider = sim.provider();
    assert!(matches!(
        block_on(provider.open(&filter(), TIMEOUT)),
        Err(TransportError::NotFound { .. })
    ));
    sim.enter_dfu_mode();
    assert!(sim.is_on_bus());
    assert!(!sim.application_started());
    let mut dev = sim.device();
    assert_eq!(block_on(status(&mut dev)).unwrap(), [0, 0, 0, 0, 2, 0]);
    assert_eq!(sim.flash()[0], 0x5a);
}
#[test]
fn the_device_can_leave_on_the_first_start_request() {
    let sim = FlipSimulator::new(config().with_fault(FlipFault::LeaveOnStart));
    let mut dev = sim.device();
    block_on(download(&mut dev, 0, &[4, 3, 1, 0, 0])).unwrap();
    assert!(sim.application_started());
    assert!(!sim.is_on_bus());
    assert!(matches!(
        block_on(download(&mut dev, 1, &[])),
        Err(TransportError::Disconnected)
    ));
}
#[test]
fn a_stalled_start_keeps_the_device_in_dfu_mode() {
    let sim = FlipSimulator::new(config().with_fault(FlipFault::StartStalls));
    let mut dev = sim.device();
    block_on(async {
        download(&mut dev, 0, &[4, 3, 1, 0, 0]).await.unwrap();
        assert!(!sim.application_started());
        assert!(matches!(
            download(&mut dev, 1, &[]).await,
            Err(TransportError::Stall)
        ));
        assert_eq!(status(&mut dev).await.unwrap(), [0x0f, 0, 0, 0, 10, 0]);
    });
    assert!(!sim.application_started());
    assert!(sim.is_on_bus());
    block_on(clear_status(&mut dev));
    block_on(async {
        download(&mut dev, 2, &[4, 3, 1, 0, 0]).await.unwrap();
        download(&mut dev, 3, &[]).await.unwrap();
    });
    assert!(sim.application_started());
    assert!(!sim.is_on_bus());
}
#[test]
fn stall_and_read_blocked_faults_match_their_configuration() {
    let configuration = config()
        .with_fault(FlipFault::Stall { request: 3 })
        .with_fault(FlipFault::Stall { request: 1 })
        .with_fault(FlipFault::Stall { request: 2 });
    let sim = FlipSimulator::new(configuration);
    let mut dev = sim.device();
    let command = display(0, 127);
    block_on(async {
        assert!(matches!(status(&mut dev).await, Err(TransportError::Stall)));
        assert_eq!(status(&mut dev).await.unwrap(), [0x0f, 0, 0, 0, 10, 0]);
        clear_status(&mut dev).await;
        assert!(matches!(
            download(&mut dev, 0, &command).await,
            Err(TransportError::Stall)
        ));
        clear_status(&mut dev).await;
        download(&mut dev, 1, &command).await.unwrap();
        assert!(matches!(
            upload(&mut dev, 2, 128).await,
            Err(TransportError::Stall)
        ));
        clear_status(&mut dev).await;
        download(&mut dev, 3, &command).await.unwrap();
        assert_eq!(upload(&mut dev, 4, 128).await.unwrap(), vec![0xff; 128]);
    });
    let sim = FlipSimulator::new(config().with_fault(FlipFault::ReadBlocked));
    let mut dev = sim.device();
    block_on(async {
        assert!(matches!(
            download(&mut dev, 0, &display(0, 127)).await,
            Err(TransportError::Stall)
        ));
        assert_eq!(status(&mut dev).await.unwrap(), [0x0f, 0, 0, 0, 10, 0]);
        clear_status(&mut dev).await;
        assert!(matches!(
            download(&mut dev, 1, &write_frame(0, &[0x00; 128])).await,
            Err(TransportError::Stall)
        ));
        assert_eq!(status(&mut dev).await.unwrap(), [0x0f, 0, 0, 0, 10, 0]);
        clear_status(&mut dev).await;
        download(&mut dev, 2, &[4, 0, 0xff]).await.unwrap();
        dev.sleep(Duration::from_millis(10)).await;
        assert_eq!(read_page(&mut dev, 0, 3).await.unwrap(), vec![0xff; 128]);
    });
}
#[test]
fn stay_busy_keeps_an_erase_busy() {
    let sim = FlipSimulator::new(config().with_fault(FlipFault::StayBusy));
    let mut dev = sim.device();
    block_on(async {
        download(&mut dev, 0, &[4, 0, 0xff]).await.unwrap();
        for _ in 0..2 {
            assert_eq!(status(&mut dev).await.unwrap(), [9, 10, 0, 0, 4, 0]);
            dev.sleep(Duration::from_millis(10)).await;
        }
    });
    assert!(sim.operations().contains(&FlipOperation::Status));
}

#[test]
fn fail_and_mismatch_faults_match_their_configuration() {
    let configuration = config()
        .with_fault(FlipFault::Fail {
            target: FlipTarget::Erase,
            status: 0x04,
        })
        .with_fault(FlipFault::Fail {
            target: FlipTarget::Write,
            status: 0x06,
        });
    let sim = FlipSimulator::new(configuration);
    assert!(sim.load_flash(0, &[0xaa; 128]));
    let mut dev = sim.device();
    block_on(async {
        download(&mut dev, 0, &[4, 0, 0xff]).await.unwrap();
        assert_eq!(status(&mut dev).await.unwrap(), [4, 0, 0, 0, 10, 0]);
        dev.control_out(class(4, 0), &[], TIMEOUT).await.unwrap();
        assert_eq!(status(&mut dev).await.unwrap(), [0, 0, 0, 0, 2, 0]);
        download(&mut dev, 1, &write_frame(0, &[0x00; 128]))
            .await
            .unwrap();
        assert_eq!(status(&mut dev).await.unwrap(), [6, 0, 0, 0, 10, 0]);
    });
    assert!(sim.flash()[..128].iter().all(|byte| *byte == 0xaa));
    let sim = FlipSimulator::new(config().with_fault(FlipFault::Mismatch { offset: 3 }));
    assert!(sim.load_flash(0, &[0x40; 128]));
    let mut dev = sim.device();
    block_on(async {
        let first = read_page(&mut dev, 0, 0).await.unwrap();
        assert_eq!(first[3], 0x40 ^ 0xff);
        let second = read_page(&mut dev, 0, 2).await.unwrap();
        assert!(second.iter().all(|byte| *byte == 0x40));
    });
}
