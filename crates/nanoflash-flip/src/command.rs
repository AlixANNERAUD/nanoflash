//! FLIP v1 commands and write frames, from Atmel doc7618.
use crate::input_error;
use alloc::string::String;
use alloc::vec::Vec;
use nanoflash_backend::error::Error;
const PROG_START: u8 = 0x01;
const DISPLAY_DATA: u8 = 0x03;
const WRITE_COMMAND: u8 = 0x04;
const FLASH: u8 = 0x00;
const ERASE_ALL: u8 = 0xFF;
const START_APP: u8 = 0x03;
/// The start-application argument that jumps to the address in the last two bytes without a
/// reset.
///
/// The 3-byte `04 03 00` watchdog form only arms a 250 ms watchdog; after that reset the fuses
/// and the board decide what runs. On the tested Mega 2560 Rev3 ATmega16U2 it returned to DFU
/// mode, while the 5-byte `04 03 01 00 00` jump left the bootloader loop and started the
/// application.
const START_JUMP: u8 = 0x01;
const WRITE_HEADER: usize = 32;
const DFU_SUFFIX: [u8; 16] = [
    0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x01, b'U', b'F', b'D', 0x10, 0x00, 0x00, 0x00, 0x00,
];
pub(crate) fn chip_erase() -> [u8; 3] {
    [WRITE_COMMAND, FLASH, ERASE_ALL]
}
/// Sends the 5-byte jump form `04 03 01 00 00` to start the application without a hardware
/// reset. The 3-byte `04 03 00` watchdog form returned the tested Mega 2560 Rev3 ATmega16U2 to
/// DFU mode after its reset, while this jump left DFU and started the application.
pub(crate) fn start_application() -> [u8; 5] {
    [WRITE_COMMAND, START_APP, START_JUMP, 0x00, 0x00]
}
pub(crate) fn display_flash(start: u16, end: u16) -> [u8; 6] {
    let [start_high, start_low] = start.to_be_bytes();
    let [end_high, end_low] = end.to_be_bytes();
    [
        DISPLAY_DATA,
        FLASH,
        start_high,
        start_low,
        end_high,
        end_low,
    ]
}
/// Encodes a write frame: the 32-byte header, the alignment padding up to the next 32-byte
/// boundary, `data` and the 16-byte DFU suffix.
pub(crate) fn write_frame(start_address: u16, data: &[u8]) -> Result<Vec<u8>, Error> {
    if data.is_empty() {
        return Err(input_error(String::from(
            "a write frame needs at least one data byte",
        )));
    }
    let length = u64::try_from(data.len()).map_err(|_| {
        input_error(String::from(
            "the write frame data is longer than the address space",
        ))
    })?;
    let end_exclusive = u64::from(start_address).checked_add(length).ok_or_else(|| {
        input_error(alloc::format!(
            "the write frame at 0x{start_address:x} with 0x{length:x} bytes overflows the 16-bit FLIP address space"
        ))
    })?;
    let end_inclusive = end_exclusive.checked_sub(1).ok_or_else(|| {
        input_error(alloc::format!(
            "the write frame at 0x{start_address:x} ends before it begins"
        ))
    })?;
    let end_address = u16::try_from(end_inclusive).map_err(|_| {
        input_error(alloc::format!(
            "the write frame at 0x{start_address:x} with 0x{length:x} bytes ends at 0x{end_inclusive:x}, past the 16-bit FLIP address space"
        ))
    })?;
    let alignment = usize::from(start_address % 32);
    let total = WRITE_HEADER
        .checked_add(alignment)
        .and_then(|size| size.checked_add(data.len()))
        .and_then(|size| size.checked_add(DFU_SUFFIX.len()))
        .ok_or(Error::OutOfMemory {
            what: String::from("write frame"),
            size: u64::MAX,
        })?;
    let mut frame = Vec::new();
    frame
        .try_reserve_exact(total)
        .map_err(|_| Error::OutOfMemory {
            what: String::from("write frame"),
            size: u64::try_from(total).unwrap_or(u64::MAX),
        })?;
    let [start_high, start_low] = start_address.to_be_bytes();
    let [end_high, end_low] = end_address.to_be_bytes();
    let mut header = [0u8; WRITE_HEADER];
    header[0] = PROG_START;
    header[1] = FLASH;
    header[2] = start_high;
    header[3] = start_low;
    header[4] = end_high;
    header[5] = end_low;
    frame.extend_from_slice(&header);
    let zeros = [0u8; WRITE_HEADER];
    frame.extend_from_slice(zeros.get(..alignment).unwrap_or_default());
    frame.extend_from_slice(data);
    frame.extend_from_slice(&DFU_SUFFIX);
    Ok(frame)
}
#[cfg(test)]
mod tests {
    use super::*;
    use nanoflash_backend::error::ErrorClass;
    #[test]
    fn commands_match_doc7618() {
        assert_eq!(chip_erase(), [0x04, 0x00, 0xFF]);
        assert_eq!(start_application(), [0x04, 0x03, 0x01, 0x00, 0x00]);
        assert_eq!(
            display_flash(0x0102, 0x0304),
            [0x03, 0x00, 0x01, 0x02, 0x03, 0x04]
        );
    }
    #[test]
    fn a_page_frame_has_a_header_the_data_and_the_suffix() {
        let frame = write_frame(0x0080, &[0xAA; 128]).expect("a 128-byte page frame");
        assert_eq!(frame.len(), 32 + 128 + 16);
        assert_eq!(&frame[..6], &[0x01, 0x00, 0x00, 0x80, 0x00, 0xFF]);
        assert!(frame[6..32].iter().all(|byte| *byte == 0));
        assert!(frame[32..160].iter().all(|byte| *byte == 0xAA));
        assert_eq!(&frame[160..], &DFU_SUFFIX);
    }
    #[test]
    fn an_empty_or_overflowing_frame_is_refused() {
        for error in [
            write_frame(0, &[]).unwrap_err(),
            write_frame(0xFFFF, &[0; 2]).unwrap_err(),
        ] {
            assert_eq!(error.class(), ErrorClass::Input);
        }
    }
}
