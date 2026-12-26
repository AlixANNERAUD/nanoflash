use super::*;
use alloc::vec;
use nanoflash_layout::transport::{
    DeviceFilter, InterfaceFilter, Recipient, RequestKind, UsbFilter,
};
use pollster::block_on;

const TIMEOUT: Duration = Duration::from_secs(1);
const OUT: u8 = 0x03;
const IN: u8 = 0x84;
const BASE: u32 = 0x1000_0000;
const EXCLUSIVE_ACCESS: u8 = 0x01;
const REBOOT: u8 = 0x02;
const FLASH_ERASE: u8 = 0x03;
const READ: u8 = 0x84;
const WRITE: u8 = 0x05;
const EXIT_XIP: u8 = 0x06;
const REBOOT2: u8 = 0x0a;
const GET_INFO: u8 = 0x8b;

fn vendor(request: u8, interface: u16) -> ControlRequest {
    ControlRequest {
        kind: RequestKind::Vendor,
        recipient: Recipient::Interface,
        request,
        value: 0,
        index: interface,
    }
}

/// A command of 32 bytes.
fn packet(id: u8, size: u8, transfer: u32, arguments: &[u8]) -> Vec<u8> {
    let mut packet = Vec::new();
    packet.extend_from_slice(&0x431f_d10bu32.to_le_bytes());
    packet.extend_from_slice(&7u32.to_le_bytes());
    packet.extend_from_slice(&[id, size, 0, 0]);
    packet.extend_from_slice(&transfer.to_le_bytes());
    let mut rest = [0u8; 16];
    rest[..arguments.len()].copy_from_slice(arguments);
    packet.extend_from_slice(&rest);
    packet
}

fn words(values: &[u32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

/// Sends a command without data and reads its end.
async fn simple(
    device: &mut PicobootDevice,
    id: u8,
    size: u8,
    arguments: &[u8],
) -> Result<(), TransportError> {
    device
        .bulk_out(OUT, &packet(id, size, 0, arguments), TIMEOUT)
        .await?;
    let mut end = [0u8; 64];
    assert_eq!(device.bulk_in(IN, &mut end, TIMEOUT).await?, 0);
    Ok(())
}

async fn read(
    device: &mut PicobootDevice,
    address: u32,
    size: u32,
) -> Result<Vec<u8>, TransportError> {
    device
        .bulk_out(
            OUT,
            &packet(READ, 8, size, &words(&[address, size])),
            TIMEOUT,
        )
        .await?;
    let mut data = vec![0u8; size as usize];
    let length = device.bulk_in(IN, &mut data, TIMEOUT).await?;
    data.truncate(length);
    device.bulk_out(OUT, &[], TIMEOUT).await?;
    Ok(data)
}

async fn write(
    device: &mut PicobootDevice,
    address: u32,
    data: &[u8],
) -> Result<(), TransportError> {
    let size = u32::try_from(data.len()).unwrap();
    device
        .bulk_out(
            OUT,
            &packet(WRITE, 8, size, &words(&[address, size])),
            TIMEOUT,
        )
        .await?;
    device.bulk_out(OUT, data, TIMEOUT).await?;
    let mut end = [0u8; 64];
    assert_eq!(device.bulk_in(IN, &mut end, TIMEOUT).await?, 0);
    Ok(())
}

async fn status(device: &mut PicobootDevice) -> [u8; 16] {
    let mut answer = [0u8; 16];
    let length = device
        .control_in(vendor(0x42, 1), &mut answer, TIMEOUT)
        .await
        .unwrap();
    assert_eq!(length, 16);
    answer
}

async fn interface_reset(device: &mut PicobootDevice) {
    device
        .control_out(vendor(0x41, 1), &[], TIMEOUT)
        .await
        .unwrap();
}

fn picoboot_filter(product: u16) -> UsbFilter {
    UsbFilter::new(DeviceFilter {
        vendor: 0x2e8a,
        product: Some(product),
        serial_number: None,
    })
    .with_interface(InterfaceFilter::new(0xff).with_subclass(0).with_protocol(0))
}

#[test]
fn the_device_shows_a_mass_storage_interface_and_the_picoboot_interface() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    let mut device = simulator.device();
    let request = ControlRequest {
        kind: RequestKind::Standard,
        recipient: Recipient::Device,
        request: 6,
        value: 0x0200,
        index: 0,
    };
    let mut descriptor = [0u8; 255];
    let length = block_on(device.control_in(request, &mut descriptor, TIMEOUT)).unwrap();
    assert_eq!(length, 9 + 2 * 23);
    assert_eq!(
        &descriptor[9 + 23..9 + 23 + 9],
        &[9, 4, 1, 0, 2, 0xff, 0, 0, 0]
    );
    assert_eq!(descriptor[9 + 23 + 9 + 2], OUT);
    assert_eq!(descriptor[9 + 23 + 16 + 2], IN);
    assert_eq!(device.identity().product, 0x000f);
}

#[test]
fn the_provider_opens_the_device_by_its_picoboot_interface() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    let mut provider = simulator.provider();
    assert!(block_on(provider.open(&picoboot_filter(0x000f), TIMEOUT)).is_ok());
    let without = PicobootSimulator::new(PicobootConfiguration::rp2350().without_picoboot());
    let error = block_on(without.provider().open(&picoboot_filter(0x000f), TIMEOUT));
    assert!(matches!(error, Err(TransportError::NotFound { .. })));
}

#[test]
fn the_read_only_memory_tells_the_version_of_the_boot_rom() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    let mut device = simulator.device();
    let header = block_on(read(&mut device, 0x10, 4)).unwrap();
    assert_eq!(header, [b'M', b'u', 2, 2]);
}

#[test]
fn an_erase_and_a_write_change_the_flash_and_a_read_gives_it_back() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    simulator.load_flash(0, &[0u8; 8192]);
    let mut device = simulator.device();
    block_on(async {
        simple(&mut device, EXCLUSIVE_ACCESS, 1, &[1])
            .await
            .unwrap();
        simple(&mut device, EXIT_XIP, 0, &[]).await.unwrap();
        simple(&mut device, FLASH_ERASE, 8, &words(&[BASE, 4096]))
            .await
            .unwrap();
        let image: Vec<u8> = (0..=255u8).cycle().take(300).collect();
        write(&mut device, BASE, &image).await.unwrap();
        let back = read(&mut device, BASE, 512).await.unwrap();
        assert_eq!(&back[..300], &image[..]);
        // The ROM fills the rest of the last page with zeros.
        assert!(back[300..512].iter().all(|byte| *byte == 0));
    });
    let flash = simulator.flash();
    assert!(flash[512..4096].iter().all(|byte| *byte == 0xff));
    // The second sector was not erased.
    assert!(flash[4096..8192].iter().all(|byte| *byte == 0));
    assert_eq!(simulator.exclusive_access(), 1);
    assert!(
        simulator
            .operations()
            .contains(&PicobootOperation::Command {
                id: FLASH_ERASE,
                arguments: [BASE, 4096, 0, 0],
                transfer: 0,
            })
    );
}

#[test]
fn a_write_only_clears_bits() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    simulator.load_flash(0, &[0x0f; 256]);
    let mut device = simulator.device();
    block_on(simple(&mut device, EXIT_XIP, 0, &[])).unwrap();
    block_on(write(&mut device, BASE, &[0xf1; 256])).unwrap();
    assert!(simulator.flash()[..256].iter().all(|byte| *byte == 0x01));
}

#[test]
fn a_failed_command_halts_the_endpoints_until_an_interface_reset() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    let mut device = simulator.device();
    block_on(async {
        let error = simple(&mut device, FLASH_ERASE, 8, &words(&[BASE + 256, 4096])).await;
        assert_eq!(error, Err(TransportError::Stall));
        let answer = status(&mut device).await;
        assert_eq!(&answer[0..4], &7u32.to_le_bytes());
        assert_eq!(&answer[4..8], &5u32.to_le_bytes());
        assert_eq!(answer[8], FLASH_ERASE);
        // Both endpoints stay halted.
        assert_eq!(
            simple(&mut device, EXIT_XIP, 0, &[]).await,
            Err(TransportError::Stall)
        );
        let mut end = [0u8; 64];
        assert_eq!(
            device.bulk_in(IN, &mut end, TIMEOUT).await,
            Err(TransportError::Stall)
        );
        device.clear_halt(IN).await.unwrap();
        device.clear_halt(OUT).await.unwrap();
        interface_reset(&mut device).await;
        simple(&mut device, EXIT_XIP, 0, &[]).await.unwrap();
    });
}

/// The status code of the last command. It resets the interface, so that another one can start.
async fn status_code(device: &mut PicobootDevice) -> u8 {
    let code = status(device).await[4];
    interface_reset(device).await;
    code
}

#[test]
fn the_flash_device_information_bounds_the_flash() {
    const MIB: u32 = 1024 * 1024;
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    let mut device = simulator.device();
    block_on(async {
        // The address is no flash address, then the default of 16 MiB does not have it.
        for (offset, code) in [(32 * MIB, 4), (16 * MIB, 10), (16 * MIB - 256, 10)] {
            let result = read(&mut device, BASE + offset, 512).await;
            assert_eq!(result, Err(TransportError::Stall));
            assert_eq!(status_code(&mut device).await, code, "0x{offset:x}");
        }
        // An erase reaches the sectors before the bound: the chip of 4 MiB wraps them.
        simulator.load_flash(4 * MIB as usize - 4096, &[0; 4096]);
        simple(&mut device, EXIT_XIP, 0, &[]).await.unwrap();
        let sectors = words(&[BASE + 16 * MIB - 4096, 8192]);
        let result = simple(&mut device, FLASH_ERASE, 8, &sectors).await;
        assert_eq!(result, Err(TransportError::Stall));
        assert_eq!(status_code(&mut device).await, 10);
        assert!(simulator.flash().iter().all(|byte| *byte == 0xff));
    });
    // 2 MiB on the first chip select, 8 KiB on the second one.
    let configuration = PicobootConfiguration::rp2350().with_flash_device_information(0x1900);
    let mut device = PicobootSimulator::new(configuration).device();
    block_on(async {
        assert!(read(&mut device, BASE + 2 * MIB, 256).await.is_err());
        assert_eq!(status_code(&mut device).await, 10);
        assert!(read(&mut device, BASE + 16 * MIB, 8192).await.is_ok());
    });
}

#[test]
fn an_address_after_the_end_of_the_chip_wraps_to_its_start() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    simulator.load_flash(0, &[0x55; 256]);
    let mut device = simulator.device();
    block_on(async {
        simple(&mut device, EXIT_XIP, 0, &[]).await.unwrap();
        let end = BASE + 4 * 1024 * 1024;
        assert_eq!(read(&mut device, end, 256).await.unwrap(), [0x55; 256]);
        write(&mut device, end, &[0; 256]).await.unwrap();
    });
    assert_eq!(simulator.flash()[..256], [0; 256]);
}

#[test]
fn the_drive_takes_no_write_during_the_exclusive_access() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    let mut device = simulator.device();
    assert!(simulator.drive_is_writable());
    block_on(async {
        simple(&mut device, EXCLUSIVE_ACCESS, 1, &[1])
            .await
            .unwrap();
        assert!(!simulator.drive_is_writable());
        simple(&mut device, EXCLUSIVE_ACCESS, 1, &[0])
            .await
            .unwrap();
        assert!(simulator.drive_is_writable());
        simple(&mut device, EXCLUSIVE_ACCESS, 1, &[1])
            .await
            .unwrap();
        interface_reset(&mut device).await;
        assert!(simulator.drive_is_writable());
    });
}

async fn get_info(device: &mut PicobootDevice) -> [u8; 64] {
    device
        .bulk_out(
            OUT,
            &packet(GET_INFO, 16, 64, &[1, 0, 0, 0, 0x09, 0, 0, 0]),
            TIMEOUT,
        )
        .await
        .unwrap();
    let mut data = [0u8; 64];
    assert_eq!(device.bulk_in(IN, &mut data, TIMEOUT).await.unwrap(), 64);
    device.bulk_out(OUT, &[], TIMEOUT).await.unwrap();
    data
}

#[test]
fn get_info_tells_the_chip_and_the_flash_device() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350().with_rom_version(2, 4));
    let data = block_on(get_info(&mut simulator.device()));
    let word =
        |index: usize| u32::from_le_bytes(data[index * 4..index * 4 + 4].try_into().unwrap());
    assert_eq!(
        (word(0), word(1), word(2), word(3), word(5)),
        (5, 0x09, 1, 0x0004_0927, 0x0c00)
    );
    // The boot ROM of the A2 reads the package as zero (erratum RP2350-E23).
    let a2 = PicobootSimulator::new(PicobootConfiguration::rp2350());
    assert_eq!(&block_on(get_info(&mut a2.device()))[8..12], &[0, 0, 0, 0]);
}

#[test]
fn reboot2_starts_the_application_and_the_device_leaves_the_bus() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    let mut device = simulator.device();
    block_on(async {
        simple(&mut device, REBOOT2, 16, &words(&[0, 500, 0xffff_ffff, 0]))
            .await
            .unwrap();
        assert_eq!(
            simple(&mut device, EXIT_XIP, 0, &[]).await,
            Err(TransportError::Disconnected)
        );
        let error = simulator
            .provider()
            .open(&picoboot_filter(0x000f), TIMEOUT)
            .await;
        assert!(matches!(error, Err(TransportError::NotFound { .. })));
    });
    assert!(simulator.application_started());
    assert!(!simulator.is_on_bus());
    simulator.enter_bootsel();
    assert!(simulator.is_on_bus());
    assert!(!simulator.application_started());
}

#[test]
fn a_device_can_leave_before_the_end_of_reboot2() {
    let simulator = PicobootSimulator::new(
        PicobootConfiguration::rp2350().with_fault(PicobootFault::LeaveBeforeAcknowledgement),
    );
    let mut device = simulator.device();
    let error = block_on(simple(
        &mut device,
        REBOOT2,
        16,
        &words(&[0, 500, 0xffff_ffff, 0]),
    ));
    assert_eq!(error, Err(TransportError::Disconnected));
    assert!(simulator.application_started());
}

#[test]
fn a_command_without_its_end_stays_in_progress_until_an_interface_reset() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350().with_fault(
        PicobootFault::NoAcknowledgement {
            command: FLASH_ERASE,
        },
    ));
    let mut device = simulator.device();
    block_on(async {
        let error = simple(&mut device, FLASH_ERASE, 8, &words(&[BASE, 4096])).await;
        assert!(matches!(error, Err(TransportError::Io { .. })));
        let answer = status(&mut device).await;
        assert_eq!(&answer[4..8], &0u32.to_le_bytes());
        assert_eq!(answer[9], 1);
        interface_reset(&mut device).await;
        simple(&mut device, FLASH_ERASE, 8, &words(&[BASE, 4096]))
            .await
            .unwrap();
    });
}

#[test]
fn a_short_read_gives_half_of_the_data_and_stays_in_progress() {
    let simulator = PicobootSimulator::new(
        PicobootConfiguration::rp2350().with_fault(PicobootFault::ShortData { command: READ }),
    );
    let mut device = simulator.device();
    block_on(async {
        let command = packet(READ, 8, 4096, &words(&[BASE, 4096]));
        device.bulk_out(OUT, &command, TIMEOUT).await.unwrap();
        let mut data = [0u8; 4096];
        assert_eq!(device.bulk_in(IN, &mut data, TIMEOUT).await, Ok(2048));
        assert_eq!(status(&mut device).await[9], 1);
    });
}

#[test]
fn an_interrupted_command_changes_half_of_its_pages() {
    let configuration = PicobootConfiguration::rp2350()
        .with_fault(PicobootFault::Interrupted {
            command: FLASH_ERASE,
        })
        .with_fault(PicobootFault::Interrupted { command: WRITE });
    let simulator = PicobootSimulator::new(configuration);
    simulator.load_flash(0, &[0x55; 4096]);
    let mut device = simulator.device();
    block_on(async {
        simple(&mut device, EXIT_XIP, 0, &[]).await.unwrap();
        let sector = words(&[BASE, 4096]);
        assert!(simple(&mut device, FLASH_ERASE, 8, &sector).await.is_err());
        assert_eq!(status(&mut device).await[9], 1);
        interface_reset(&mut device).await;
        assert_eq!(simulator.flash()[2047..2049], [0xff, 0x55]);
        // The reset aborted the flash: without `EXIT_XIP`, the same command does nothing.
        simple(&mut device, FLASH_ERASE, 8, &sector).await.unwrap();
        assert_eq!(simulator.flash()[2047..2049], [0xff, 0x55]);
        simple(&mut device, EXIT_XIP, 0, &[]).await.unwrap();
        assert!(write(&mut device, BASE, &[0x11; 512]).await.is_err());
        assert_eq!(simulator.flash()[255..257], [0x11, 0xff]);
    });
}

#[test]
fn a_device_can_leave_after_some_commands() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350().with_fault(
        PicobootFault::LeaveAfter {
            command: WRITE,
            successes: 1,
        },
    ));
    let mut device = simulator.device();
    block_on(async {
        write(&mut device, BASE, &[0; 256]).await.unwrap();
        let error = write(&mut device, BASE + 256, &[0; 256]).await;
        assert_eq!(error, Err(TransportError::Disconnected));
    });
    assert!(!simulator.is_on_bus());
    assert!(!simulator.application_started());
}

#[test]
fn a_fault_after_some_commands_fails_the_next_one() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350().with_fault(
        PicobootFault::FailAfter {
            command: WRITE,
            successes: 1,
            status: 8,
        },
    ));
    let mut device = simulator.device();
    block_on(async {
        write(&mut device, BASE, &[0; 256]).await.unwrap();
        assert_eq!(
            write(&mut device, BASE + 256, &[0; 256]).await,
            Err(TransportError::Stall)
        );
        assert_eq!(&status(&mut device).await[4..8], &8u32.to_le_bytes());
    });
}

#[test]
fn an_rp2040_has_no_get_info() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2040());
    let mut device = simulator.device();
    block_on(async {
        assert_eq!(
            read(&mut device, 0x10, 4).await.unwrap(),
            [b'M', b'u', 1, 3]
        );
        device
            .bulk_out(OUT, &packet(GET_INFO, 16, 64, &[1]), TIMEOUT)
            .await
            .unwrap_err();
        assert_eq!(&status(&mut device).await[4..8], &1u32.to_le_bytes());
    });
}

#[test]
fn an_rp2040_starts_the_application_with_reboot() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2040());
    let mut device = simulator.device();
    block_on(simple(&mut device, REBOOT, 12, &words(&[0, 0, 500]))).unwrap();
    assert!(simulator.application_started());
    assert!(!simulator.is_on_bus());
    // Each chip has its own command.
    for (configuration, id, size) in [
        (PicobootConfiguration::rp2040(), REBOOT2, 16),
        (PicobootConfiguration::rp2350(), REBOOT, 12),
    ] {
        let simulator = PicobootSimulator::new(configuration);
        let mut device = simulator.device();
        assert_eq!(
            block_on(simple(&mut device, id, size, &words(&[0, 0, 500]))),
            Err(TransportError::Stall)
        );
        assert_eq!(block_on(status_code(&mut device)), 1);
        assert!(simulator.is_on_bus());
    }
}

#[test]
fn an_rp2040_does_not_tell_that_it_refused_an_erase() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2040());
    simulator.load_flash(0, &[0x55; 8192]);
    let mut device = simulator.device();
    block_on(async {
        simple(&mut device, EXIT_XIP, 0, &[]).await.unwrap();
        // The address is not on a sector, then it is in the RAM.
        for address in [0x1000_0100, 0x2000_0000] {
            simple(&mut device, FLASH_ERASE, 8, &words(&[address, 4096]))
                .await
                .unwrap();
            assert_eq!(status_code(&mut device).await, 0);
        }
        assert!(simulator.flash()[..8192].iter().all(|byte| *byte == 0x55));
        // An erase after 16 MiB reaches the chip as another command.
        simple(&mut device, FLASH_ERASE, 8, &words(&[0x1100_0000, 4096]))
            .await
            .unwrap();
        assert!(simulator.flash()[..8192].iter().all(|byte| *byte == 0x55));
        simple(&mut device, FLASH_ERASE, 8, &words(&[BASE, 4096]))
            .await
            .unwrap();
        // A read tells an address that is wrong.
        assert!(read(&mut device, 0x1000_0010, 4).await.is_err());
        assert_eq!(status_code(&mut device).await, 5);
    });
    assert!(simulator.flash()[..4096].iter().all(|byte| *byte == 0xff));
    assert!(
        simulator.flash()[4096..8192]
            .iter()
            .all(|byte| *byte == 0x55)
    );
}

#[test]
fn a_command_with_a_bad_magic_number_stalls() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    let mut device = simulator.device();
    let mut command = packet(EXIT_XIP, 0, 0, &[]);
    command[0] = 0;
    assert_eq!(
        block_on(device.bulk_out(OUT, &command, TIMEOUT)),
        Err(TransportError::Stall)
    );
}

#[test]
fn an_aborted_flash_reads_zeros_and_keeps_its_bytes_until_exit_xip() {
    let simulator = PicobootSimulator::new(PicobootConfiguration::rp2350());
    simulator.load_flash(0, &[0x55; 4096]);
    let mut device = simulator.device();
    block_on(async {
        // The configuration of the device aborted the flash.
        assert_eq!(read(&mut device, BASE, 256).await.unwrap(), [0; 256]);
        let sector = words(&[BASE, 4096]);
        simple(&mut device, FLASH_ERASE, 8, &sector).await.unwrap();
        write(&mut device, BASE, &[0; 256]).await.unwrap();
        assert_eq!(simulator.flash()[..4096], [0x55; 4096]);
        simple(&mut device, EXIT_XIP, 0, &[]).await.unwrap();
        assert_eq!(read(&mut device, BASE, 256).await.unwrap(), [0x55; 256]);
        // A reset between two commands does not abort the flash.
        interface_reset(&mut device).await;
        assert_eq!(read(&mut device, BASE, 256).await.unwrap(), [0x55; 256]);
        // A reset in the middle of a command does: here the host reads a part of the data.
        let command = packet(READ, 8, 512, &words(&[BASE, 512]));
        device.bulk_out(OUT, &command, TIMEOUT).await.unwrap();
        let mut part = [0u8; 256];
        device.bulk_in(IN, &mut part, TIMEOUT).await.unwrap();
        assert_eq!(status(&mut device).await[9], 1);
        interface_reset(&mut device).await;
        assert_eq!(read(&mut device, BASE, 256).await.unwrap(), [0; 256]);
        // `GET_INFO` ends the abort too.
        get_info(&mut device).await;
        assert_eq!(read(&mut device, BASE, 256).await.unwrap(), [0x55; 256]);
    });
}
