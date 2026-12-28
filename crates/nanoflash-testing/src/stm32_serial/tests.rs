use super::*;
use alloc::vec;
use pollster::block_on;

const SECOND: Duration = Duration::from_secs(1);

fn chip(configuration: Stm32SerialConfiguration) -> (Stm32SerialSimulator, Stm32SerialPort) {
    let simulator = Stm32SerialSimulator::new(configuration);
    let mut port = simulator.port();
    block_on(port.set_parity(Parity::Even)).unwrap();
    (simulator, port)
}

fn send(port: &mut Stm32SerialPort, bytes: &[u8]) -> Vec<u8> {
    block_on(async {
        port.write(bytes).await.unwrap();
        let mut answer = vec![0; 600];
        let count = port.read(&mut answer, SECOND).await.unwrap();
        answer.truncate(count);
        answer
    })
}

/// Sends `bytes` and their checksum.
fn send_summed(port: &mut Stm32SerialPort, bytes: &[u8]) -> Vec<u8> {
    let mut frame = bytes.to_vec();
    frame.push(bytes.iter().fold(0, |sum, byte| sum ^ byte));
    send(port, &frame)
}

fn synced(configuration: Stm32SerialConfiguration) -> (Stm32SerialSimulator, Stm32SerialPort) {
    let (simulator, mut port) = chip(configuration);
    assert_eq!(send(&mut port, &[0x7f]), [0x79]);
    (simulator, port)
}

#[test]
fn the_line_needs_even_parity_and_one_baud_rate() {
    let simulator = Stm32SerialSimulator::new(Stm32SerialConfiguration::stm32f103());
    let mut port = simulator.port();
    assert!(send(&mut port, &[0x7f]).is_empty());
    block_on(port.set_parity(Parity::Even)).unwrap();
    assert_eq!(send(&mut port, &[0x7f]), [0x79]);
    block_on(port.set_baud_rate(57_600)).unwrap();
    assert!(send(&mut port, &[0x02, 0xfd]).is_empty());
    block_on(port.set_baud_rate(115_200)).unwrap();
    assert_eq!(send(&mut port, &[0x02, 0xfd]), [0x79, 1, 0x04, 0x10, 0x79]);
}

#[test]
fn a_second_sync_is_a_command_that_the_bootloader_refuses() {
    let (_, mut port) = synced(Stm32SerialConfiguration::stm32f103());
    assert!(send(&mut port, &[0x7f]).is_empty());
    assert_eq!(send(&mut port, &[0x7f]), [0x1f]);
    assert_eq!(send(&mut port, &[0x02, 0xfd]), [0x79, 1, 0x04, 0x10, 0x79]);
}

#[test]
fn get_lists_the_erase_command_of_the_chip() {
    for (configuration, erase) in [
        (Stm32SerialConfiguration::stm32f103(), 0x43),
        (Stm32SerialConfiguration::stm32f411(), 0x44),
    ] {
        let (_, mut port) = synced(configuration);
        let answer = send(&mut port, &[0x00, 0xff]);
        assert_eq!(answer[0], 0x79);
        // The version and 11 commands, less one.
        assert_eq!(usize::from(answer[1]) + 4, answer.len());
        assert_eq!(answer[9], erase);
        assert_eq!(answer.last(), Some(&0x79));
    }
}

#[test]
fn a_page_is_erased_then_written_then_read() {
    let (simulator, mut port) = synced(Stm32SerialConfiguration::stm32f103());
    assert!(simulator.load_flash(0x400, &[0; 0x400]));
    assert_eq!(send(&mut port, &[0x43, 0xbc]), [0x79]);
    assert_eq!(send_summed(&mut port, &[0, 1]), [0x79]);
    assert_eq!(&simulator.flash()[0x400..0x800], &[0xff; 0x400]);
    assert_eq!(send(&mut port, &[0x31, 0xce]), [0x79]);
    assert_eq!(send_summed(&mut port, &[8, 0, 4, 0]), [0x79]);
    assert_eq!(send_summed(&mut port, &[3, 1, 2, 3, 4]), [0x79]);
    assert_eq!(send(&mut port, &[0x11, 0xee]), [0x79]);
    assert_eq!(send_summed(&mut port, &[8, 0, 4, 0]), [0x79]);
    assert_eq!(send(&mut port, &[4, 0xfb]), [0x79, 1, 2, 3, 4, 0xff]);
    assert_eq!(
        simulator.operations(),
        [
            Stm32SerialOperation::Erase(vec![1]),
            Stm32SerialOperation::Write {
                address: 0x0800_0400,
                length: 4
            },
            Stm32SerialOperation::Read {
                address: 0x0800_0400,
                length: 5
            },
        ]
    );
}

#[test]
fn a_write_only_clears_bits() {
    let (simulator, mut port) = synced(Stm32SerialConfiguration::stm32f411());
    assert!(simulator.load_flash(0, &[0x0f; 4]));
    send(&mut port, &[0x31, 0xce]);
    send_summed(&mut port, &[8, 0, 0, 0]);
    assert_eq!(send_summed(&mut port, &[3, 0xf1, 0xff, 0x00, 0x33]), [0x79]);
    assert_eq!(&simulator.flash()[..4], &[0x01, 0x0f, 0x00, 0x03]);
}

#[test]
fn bad_frames_are_refused_and_change_nothing() {
    let (simulator, mut port) = synced(Stm32SerialConfiguration::stm32f411());
    assert!(simulator.load_flash(0, &[0x55; 8]));
    // A bad complement, `Erase` on a chip with `Extended Erase`, and an unknown command.
    for command in [[0x02, 0x02], [0x43, 0xbc], [0x55, 0xaa]] {
        assert_eq!(send(&mut port, &command), [0x1f], "{command:x?}");
    }
    // A bad checksum of an address.
    send(&mut port, &[0x31, 0xce]);
    assert_eq!(send(&mut port, &[8, 0, 0, 0, 0]), [0x1f]);
    // An address that is not a multiple of 4, and one after the flash.
    for address in [[8, 0, 0, 2], [8, 8, 0, 0]] {
        send(&mut port, &[0x31, 0xce]);
        assert_eq!(send_summed(&mut port, &address), [0x1f], "{address:x?}");
    }
    // A length that is not a multiple of 4.
    send(&mut port, &[0x31, 0xce]);
    send_summed(&mut port, &[8, 0, 0, 0]);
    assert_eq!(send_summed(&mut port, &[1, 0, 0]), [0x1f]);
    // The mass erase, a page that does not exist, and a bad checksum.
    for pages in [&[0xff, 0xff, 0][..], &[0, 0, 0, 8, 8], &[0, 0, 0, 1, 0]] {
        assert_eq!(send(&mut port, &[0x44, 0xbb]), [0x79]);
        assert_eq!(send(&mut port, pages), [0x1f], "{pages:x?}");
    }
    assert_eq!(&simulator.flash()[..8], &[0x55; 8]);
    assert_eq!(simulator.operations(), []);
}

#[test]
fn an_erase_takes_time() {
    let (_, mut port) = synced(Stm32SerialConfiguration::stm32f103());
    send(&mut port, &[0x43, 0xbc]);
    // The mass erase of `Erase` is refused at once.
    assert_eq!(send(&mut port, &[0xff, 0x00]), [0x1f]);
    let (_, mut port) = synced(Stm32SerialConfiguration::stm32f411());
    send(&mut port, &[0x44, 0xbb]);
    block_on(async {
        port.write(&[0, 0, 0, 7, 7]).await.unwrap();
        let mut answer = [0; 1];
        let short = Duration::from_millis(500);
        assert_eq!(port.read(&mut answer, short).await.unwrap(), 0);
        assert_eq!(port.read(&mut answer, short).await.unwrap(), 1);
        assert_eq!(answer, [0x79]);
    });
}

#[test]
fn the_size_of_the_flash_is_in_the_register() {
    let (_, mut port) = synced(Stm32SerialConfiguration::stm32f103());
    send(&mut port, &[0x11, 0xee]);
    assert_eq!(send_summed(&mut port, &[0x1f, 0xff, 0xf7, 0xe0]), [0x79]);
    assert_eq!(send(&mut port, &[1, 0xfe]), [0x79, 128, 0]);

    // The STM32F4 gives the whole block only.
    let (_, mut port) = synced(Stm32SerialConfiguration::stm32f411());
    send(&mut port, &[0x11, 0xee]);
    assert_eq!(send_summed(&mut port, &[0x1f, 0xff, 0x7a, 0x22]), [0x1f]);
    send(&mut port, &[0x11, 0xee]);
    send_summed(&mut port, &[0x1f, 0xff, 0x7a, 0x00]);
    let block = send(&mut port, &[0xff, 0x00]);
    assert_eq!(block.len(), 257);
    assert_eq!(&block[0x23..0x25], &[0x00, 0x02]);
}

#[test]
fn a_read_protected_chip_gives_its_identifier_only() {
    let (_, mut port) = synced(Stm32SerialConfiguration::stm32f103().with_read_protection());
    assert_eq!(send(&mut port, &[0x02, 0xfd]).len(), 5);
    for command in [0x11_u8, 0x21, 0x31, 0x43] {
        assert_eq!(send(&mut port, &[command, !command]), [0x1f]);
    }
}

#[test]
fn go_starts_the_application_and_the_bootloader_is_gone() {
    let (simulator, mut port) = synced(Stm32SerialConfiguration::stm32f103());
    assert!(!simulator.application_runs());
    send(&mut port, &[0x21, 0xde]);
    assert_eq!(send_summed(&mut port, &[8, 0, 0, 0]), [0x79]);
    assert!(simulator.application_runs());
    assert!(send(&mut port, &[0x7f]).is_empty());
    simulator.enter_bootloader();
    assert_eq!(send(&mut port, &[0x7f]), [0x79]);
}

#[test]
fn the_reset_lines_choose_what_starts() {
    let (simulator, mut port) = chip(Stm32SerialConfiguration::stm32f103().with_reset_lines());
    assert!(simulator.application_runs());
    for (dtr, rts, runs) in [(true, true, false), (false, true, false)] {
        block_on(port.set_signals(Signals { dtr, rts })).unwrap();
        assert_eq!(simulator.application_runs(), runs);
    }
    assert_eq!(send(&mut port, &[0x7f]), [0x79]);
    for (dtr, rts, runs) in [(true, false, false), (false, false, true)] {
        block_on(port.set_signals(Signals { dtr, rts })).unwrap();
        assert_eq!(simulator.application_runs(), runs);
    }
}

#[test]
fn the_faults_show() {
    let (_, mut port) = synced(
        Stm32SerialConfiguration::stm32f103()
            .with_device_identifier(0x999)
            .with_fault(Stm32SerialFault::Refuse(0x21))
            .with_fault(Stm32SerialFault::FlashSizeUnreadable)
            .with_fault(Stm32SerialFault::SilentAfter {
                command: 0x02,
                after: 1,
            }),
    );
    assert_eq!(send(&mut port, &[0x21, 0xde]), [0x1f]);
    send(&mut port, &[0x11, 0xee]);
    assert_eq!(send_summed(&mut port, &[0x1f, 0xff, 0xf7, 0xe0]), [0x1f]);
    assert_eq!(send(&mut port, &[0x02, 0xfd]), [0x79, 1, 0x09, 0x99, 0x79]);
    assert!(send(&mut port, &[0x02, 0xfd]).is_empty());

    let (simulator, mut port) = synced(
        Stm32SerialConfiguration::stm32f103()
            .with_fault(Stm32SerialFault::WriteProtected(0))
            .with_fault(Stm32SerialFault::StuckByte(2)),
    );
    assert!(simulator.load_flash(0, &[0x77; 4]));
    send(&mut port, &[0x43, 0xbc]);
    assert_eq!(send_summed(&mut port, &[0, 0]), [0x79]);
    assert_eq!(&simulator.flash()[..4], &[0x77; 4]);
    send(&mut port, &[0x31, 0xce]);
    send_summed(&mut port, &[8, 0, 0, 0]);
    assert_eq!(send_summed(&mut port, &[3, 0, 0, 0, 0]), [0x79]);
    send(&mut port, &[0x11, 0xee]);
    send_summed(&mut port, &[8, 0, 0, 0]);
    assert_eq!(send(&mut port, &[3, 0xfc]), [0x79, 0x77, 0x77, 0, 0x77]);
}

#[test]
fn the_provider_finds_no_other_port() {
    let filter = DeviceFilter {
        vendor: 0x1a86,
        product: Some(0x7523),
        serial_number: None,
    };
    let simulator = Stm32SerialSimulator::new(Stm32SerialConfiguration::stm32f103());
    let opened = block_on(simulator.provider().open(&filter, 115_200, SECOND));
    assert!(matches!(opened, Err(TransportError::NotFound { .. })));
    assert_eq!(simulator.port().identity(), None);
}
