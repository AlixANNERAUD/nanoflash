use super::Chip;
use super::command::*;
use super::slip;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

fn hex(bytes: &[u8]) -> String {
    let mut out = String::new();
    for (index, byte) in bytes.iter().enumerate() {
        if index > 0 {
            out.push(' ');
        }
        write!(out, "{byte:02x}").unwrap();
    }
    out
}

fn frame(text: &str) -> Vec<u8> {
    text.split_whitespace()
        .map(|part| u8::from_str_radix(part, 16).unwrap())
        .collect()
}

fn encoded(opcode: u8, data: &[u8]) -> String {
    hex(&slip::encode(&request(opcode, data, 0)))
}

#[test]
fn encodes_sync() {
    assert_eq!(
        hex(&slip::encode(&request(opcode::SYNC, &SYNC_DATA, 0))),
        "c0 00 08 24 00 00 00 00 00 07 07 12 20 55 55 55 55 55 55 55 55 55 55 55 55 55 55 55 55 55 55 55 55 55 55 55 55 55 55 55 55 55 55 55 55 c0"
    );
}

#[test]
fn encodes_requests() {
    assert_eq!(
        encoded(opcode::READ_REG, &words(&[0x4000_1000])),
        "c0 00 0a 04 00 00 00 00 00 00 10 00 40 c0"
    );
    assert_eq!(
        encoded(
            opcode::WRITE_REG,
            &words(&[0x6000_80B0, super::chip::WATCHDOG_KEY, 0xFFFF_FFFF, 0])
        ),
        "c0 00 09 10 00 00 00 00 00 b0 80 00 60 a1 3a d8 50 ff ff ff ff 00 00 00 00 c0"
    );
    assert_eq!(
        encoded(opcode::SPI_ATTACH, &words(&[0, 0])),
        "c0 00 0d 08 00 00 00 00 00 00 00 00 00 00 00 00 00 c0"
    );
    assert_eq!(
        encoded(opcode::READ_FLASH_SLOW, &words(&[0x1000, 64])),
        "c0 00 0e 08 00 00 00 00 00 00 10 00 00 40 00 00 00 c0"
    );
    assert_eq!(name(opcode::READ_FLASH_SLOW), "READ_FLASH_SLOW");
    assert_eq!(
        encoded(
            opcode::SPI_SET_PARAMS,
            &words(&[0, 0x80_0000, 0x1_0000, 0x1000, 0x100, 0xFFFF])
        ),
        "c0 00 0b 18 00 00 00 00 00 00 00 00 00 00 00 80 00 00 00 01 00 00 10 00 00 00 01 00 00 ff ff 00 00 c0"
    );
    assert_eq!(
        encoded(opcode::CHANGE_BAUDRATE, &words(&[460_800, 0])),
        "c0 00 0f 08 00 00 00 00 00 00 08 07 00 00 00 00 00 c0"
    );
    assert_eq!(
        encoded(
            opcode::FLASH_DEFL_BEGIN,
            &begin_data(0x1000, 1, 0x400, 0, true)
        ),
        "c0 00 10 14 00 00 00 00 00 00 10 00 00 01 00 00 00 00 04 00 00 00 00 00 00 00 00 00 00 c0"
    );
    assert_eq!(
        encoded(
            opcode::FLASH_DEFL_BEGIN,
            &begin_data(0x1000, 1, 0x400, 0x1000, false)
        ),
        "c0 00 10 10 00 00 00 00 00 00 10 00 00 01 00 00 00 00 04 00 00 00 10 00 00 c0"
    );
    assert_eq!(
        encoded(opcode::SPI_FLASH_MD5, &words(&[0, 0x1000, 0, 0])),
        "c0 00 13 10 00 00 00 00 00 00 00 00 00 00 10 00 00 00 00 00 00 00 00 00 00 c0"
    );
    assert_eq!(
        encoded(opcode::GET_SECURITY_INFO, &[]),
        "c0 00 14 00 00 00 00 00 00 c0"
    );
}

#[test]
fn block_checksum_is_seeded_xor() {
    let (payload, checksum) = block(&[0x01, 0x02], 3);
    assert_eq!(checksum, 0xEC);
    assert_eq!(payload[..16], words(&[2, 3, 0, 0])[..]);
    assert_eq!(payload[16..], [0x01, 0x02]);
}

#[test]
fn parses_rom_responses() {
    let ok = parse_response(
        &frame("01 0a 04 00 83 1d f0 00 00 00 00 00"),
        ROM_STATUS_LENGTH,
    )
    .unwrap();
    assert_eq!(
        (ok.opcode, ok.value, ok.status, ok.error),
        (0x0A, 0x00F0_1D83, 0, 0)
    );
    assert!(ok.data.is_empty());
    let failed = parse_response(
        &frame("01 14 04 00 00 00 00 00 01 05 00 00"),
        ROM_STATUS_LENGTH,
    )
    .unwrap();
    assert_eq!((failed.status, failed.error), (1, 5));
    assert!(
        parse_response(
            &frame("00 0a 04 00 83 1d f0 00 00 00 00 00"),
            ROM_STATUS_LENGTH
        )
        .is_none()
    );
    assert!(
        parse_response(
            &frame("01 0a 05 00 83 1d f0 00 00 00 00 00"),
            ROM_STATUS_LENGTH
        )
        .is_none()
    );
    assert!(
        parse_response(
            &frame("01 0a 03 00 83 1d f0 00 00 00 00"),
            ROM_STATUS_LENGTH
        )
        .is_none()
    );
}

#[test]
fn parses_stub_responses() {
    // The flasher stub ends a response with 2 bytes of status, and the ROM loader with 4.
    let stub = frame("01 d2 02 00 00 00 00 00 00 00");
    let ok = parse_response(&stub, STUB_STATUS_LENGTH).unwrap();
    assert_eq!((ok.opcode, ok.status, ok.error), (0xD2, 0, 0));
    assert!(ok.data.is_empty());
    let failed = parse_response(&frame("01 d2 02 00 00 00 00 00 c4 00"), STUB_STATUS_LENGTH);
    assert_eq!(
        failed.map(|response| (response.status, response.error)),
        Some((0xC4, 0))
    );
    // With data: the status stays at the end.
    let with_data = parse_response(
        &frame("01 0b 04 00 00 00 00 00 aa bb 00 00"),
        STUB_STATUS_LENGTH,
    );
    assert_eq!(
        with_data.map(|response| response.data),
        Some(alloc::vec![0xAA, 0xBB])
    );
    // A frame without the whole status is not a response.
    assert!(parse_response(&frame("01 d2 01 00 00 00 00 00 00"), STUB_STATUS_LENGTH).is_none());
    assert!(parse_response(&stub, ROM_STATUS_LENGTH).is_none());
    assert_eq!(name(opcode::READ_FLASH), "READ_FLASH");
}

#[test]
fn decoder_unescapes_and_keeps_noise() {
    let mut decoder = slip::Decoder::new();
    let mut frames = Vec::new();
    let mut stream = b"rst:0x1 boot:0x8\r\n".to_vec();
    stream.extend(frame("c0 01 0a 04 00 c8 db dc db dd 00 00 00 00 00 c0"));
    for byte in stream {
        frames.extend(decoder.push(byte));
    }
    assert_eq!(frames.len(), 1);
    assert_eq!(
        parse_response(&frames[0], ROM_STATUS_LENGTH).unwrap().value,
        0x00DB_C0C8
    );
    assert_eq!(decoder.take_noise(), b"rst:0x1 boot:0x8\r\n");
}

#[test]
fn parses_md5() {
    let expected = [
        0xa0, 0xc1, 0x66, 0x16, 0xc9, 0x19, 0x07, 0xbd, 0x14, 0xe9, 0x99, 0x98, 0x6c, 0xf8, 0x22,
        0xd5,
    ];
    assert_eq!(
        parse_md5(b"a0c16616c91907bd14e999986cf822d5"),
        Some(expected)
    );
    assert_eq!(
        parse_md5(b"A0C16616C91907BD14E999986CF822D5"),
        Some(expected)
    );
    assert_eq!(parse_md5(b"a0c16616c91907bd14e999986cf822d"), None);
}

#[test]
fn names() {
    assert_eq!(name(opcode::SPI_FLASH_MD5), "SPI_FLASH_MD5");
}

#[test]
fn detects_chips() {
    use super::chip::flash_size;
    assert_eq!(Chip::from_chip_id(9), Some(Chip::Esp32S3));
    assert_eq!(Chip::from_magic(0x00F0_1D83), Some(Chip::Esp32));
    assert_eq!(Chip::from_magic(0x4361_606F), Some(Chip::Esp32C3));
    assert_eq!(Chip::from_magic(0x1234), None);
    assert_eq!(flash_size(0x17), Some(8 * 1024 * 1024));
    assert_eq!(flash_size(0xFF), None);
    assert_eq!(Chip::Esp32S3.name(), "esp32-s3");
    assert!(!Chip::Esp32.has_encryption_word());
    assert_eq!(Chip::Esp32.spi_registers().data, 0x3FF4_2080);
    assert_eq!(Chip::Esp32C6.spi_registers().miso_length, 0x6000_3028);
    assert_eq!(Chip::Esp32S3.watchdog().unwrap().write_protect, 0x6000_80B0);
    assert!(Chip::Esp32C6.watchdog().is_none());
}

#[test]
fn plans_the_baud_rate() {
    use super::{BaudRatePlan, plan_baud_rate};
    // A UART bridge switches to 460800 baud unless told otherwise.
    assert_eq!(
        plan_baud_rate(None, Chip::Esp32, false),
        BaudRatePlan::Change(460_800)
    );
    assert_eq!(
        plan_baud_rate(Some(921_600), Chip::Esp32, false),
        BaudRatePlan::Change(921_600)
    );
    assert_eq!(
        plan_baud_rate(Some(115_200), Chip::Esp32, false),
        BaudRatePlan::Keep
    );
    // USB-Serial-JTAG and the ESP32-C2 stay at 115200 baud, and say so when asked for more.
    assert_eq!(
        plan_baud_rate(None, Chip::Esp32S3, true),
        BaudRatePlan::Keep
    );
    assert_eq!(
        plan_baud_rate(None, Chip::Esp32C2, false),
        BaudRatePlan::Keep
    );
    assert!(matches!(
        plan_baud_rate(Some(460_800), Chip::Esp32C2, false),
        BaudRatePlan::Refuse(460_800, reason) if reason.contains("ESP32-C2")
    ));
    assert!(matches!(
        plan_baud_rate(Some(460_800), Chip::Esp32S3, true),
        BaudRatePlan::Refuse(460_800, reason) if reason.contains("USB-Serial-JTAG")
    ));
}

#[test]
fn reads_the_boot_mode_from_the_boot_log() {
    use super::wrong_boot_mode;
    assert_eq!(
        wrong_boot_mode(b"\x00rst:0x1 (POWERON),boot:0x8 (SPI_FAST_FLASH_BOOT)\r\n").as_deref(),
        Some("0x8")
    );
    assert_eq!(
        wrong_boot_mode(b"boot:0x13 (SPI_FAST_FLASH_BOOT)").as_deref(),
        Some("0x13")
    );
    assert_eq!(
        wrong_boot_mode(b"boot:0x3 (DOWNLOAD_BOOT)\r\nwaiting for download\r\n"),
        None
    );
    assert_eq!(wrong_boot_mode(b"boot:0x"), None);
    assert_eq!(wrong_boot_mode(b"boot:0xzz"), None);
    assert_eq!(wrong_boot_mode(b""), None);
}

/// The request `GET_SECURITY_INFO` as a line of a transcript.
fn security_request() -> String {
    format!(
        "> {}\n",
        hex(&slip::encode(&request(opcode::GET_SECURITY_INFO, &[], 0)))
    )
}

/// The answer of an ESP32-S3 with `flags`, as a line of a transcript.
fn security_answer(flags: u32) -> String {
    // Flags, the count of flash encryptions, 7 key purposes, the chip identifier (ESP32-S3) and
    // the chip revision.
    let mut data = flags.to_le_bytes().to_vec();
    data.extend_from_slice(&[0; 8]);
    data.extend_from_slice(&9_u32.to_le_bytes());
    data.extend_from_slice(&[0; 4]);
    let mut frame = alloc::vec![0x01, 0x14, 24, 0, 0, 0, 0, 0];
    frame.extend_from_slice(&data);
    frame.extend_from_slice(&[0; 4]);
    format!("< {}\n", hex(&slip::encode(&frame)))
}

/// What `security_info` reads from `transcript`, and whether it used all of it.
fn security_info_of(transcript: &str) -> (super::SecurityInformation, bool) {
    use super::{EspressifBackend, EspressifOptions};
    use nanoflash_layout::manifest::ResetSequence;
    use nanoflash_testing::{Transcript, replay};
    use pollster::block_on;

    let (port, mut provider) = replay(Transcript::parse(transcript).unwrap());
    let information = {
        let mut backend = EspressifBackend::new(
            port,
            &mut provider,
            Some(ResetSequence::None),
            EspressifOptions::default(),
        )
        .unwrap();
        block_on(backend.security_info()).unwrap()
    };
    (information, provider.finish().is_ok())
}

#[test]
fn reads_the_security_flags() {
    for (flags, secure_download_mode, secure_boot) in [
        (0, false, false),
        (1, false, true),
        (1 << 2, true, false),
        (1 | 1 << 2, true, true),
    ] {
        let transcript = security_request() + &security_answer(flags);
        assert_eq!(
            security_info_of(&transcript),
            (
                super::SecurityInformation {
                    chip_id: Some(9),
                    secure_download_mode,
                    secure_boot,
                    flash_encrypted: Some(false)
                },
                true
            ),
            "{flags:#x}"
        );
    }
}

#[test]
fn the_refusal_of_an_esp32_ends_the_wait() {
    // Recorded from an ESP32. A read after the refusal would get the disconnection and fail.
    let transcript =
        security_request() + "< c0 01 08 04 00 07 12 55 55 01 05 00 00 c0\n! disconnect\n";
    assert_eq!(
        security_info_of(&transcript),
        (super::SecurityInformation::default(), false)
    );
}

#[test]
fn a_late_answer_to_sync_is_not_a_refusal() {
    let transcript =
        security_request() + "< c0 01 08 04 00 07 07 12 20 00 00 00 00 c0\n" + &security_answer(0);
    let (information, used) = security_info_of(&transcript);
    assert_eq!(information.chip_id, Some(9));
    assert!(used);
}

#[test]
fn another_error_of_sync_is_not_a_refusal() {
    let transcript =
        security_request() + "< c0 01 08 04 00 07 07 12 20 01 06 00 00 c0\n" + &security_answer(0);
    let (information, used) = security_info_of(&transcript);
    assert_eq!(information.chip_id, Some(9));
    assert!(used);
}
