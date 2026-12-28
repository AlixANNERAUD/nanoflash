//! Encoding of ROM loader requests and parsing of its responses.

use alloc::vec::Vec;

/// The command opcodes the backend uses.
pub(crate) mod opcode {
    pub const FLASH_BEGIN: u8 = 0x02;
    pub const FLASH_DATA: u8 = 0x03;
    pub const FLASH_END: u8 = 0x04;
    pub const MEM_BEGIN: u8 = 0x05;
    pub const MEM_END: u8 = 0x06;
    pub const MEM_DATA: u8 = 0x07;
    pub const SYNC: u8 = 0x08;
    pub const WRITE_REG: u8 = 0x09;
    pub const READ_REG: u8 = 0x0A;
    pub const SPI_SET_PARAMS: u8 = 0x0B;
    pub const SPI_ATTACH: u8 = 0x0D;
    pub const READ_FLASH_SLOW: u8 = 0x0E;
    pub const CHANGE_BAUDRATE: u8 = 0x0F;
    pub const FLASH_DEFL_BEGIN: u8 = 0x10;
    pub const FLASH_DEFL_DATA: u8 = 0x11;
    pub const SPI_FLASH_MD5: u8 = 0x13;
    pub const GET_SECURITY_INFO: u8 = 0x14;
    /// A command of the flasher stub, not of the ROM loader.
    #[cfg(any(test, feature = "stub"))]
    pub const READ_FLASH: u8 = 0xD2;
}

/// The name of an opcode, for messages.
pub(crate) fn name(opcode: u8) -> &'static str {
    match opcode {
        opcode::FLASH_BEGIN => "FLASH_BEGIN",
        opcode::FLASH_DATA => "FLASH_DATA",
        opcode::FLASH_END => "FLASH_END",
        opcode::MEM_BEGIN => "MEM_BEGIN",
        opcode::MEM_END => "MEM_END",
        opcode::MEM_DATA => "MEM_DATA",
        opcode::SYNC => "SYNC",
        opcode::WRITE_REG => "WRITE_REG",
        opcode::READ_REG => "READ_REG",
        opcode::SPI_SET_PARAMS => "SPI_SET_PARAMS",
        opcode::SPI_ATTACH => "SPI_ATTACH",
        opcode::READ_FLASH_SLOW => "READ_FLASH_SLOW",
        opcode::CHANGE_BAUDRATE => "CHANGE_BAUDRATE",
        opcode::FLASH_DEFL_BEGIN => "FLASH_DEFL_BEGIN",
        opcode::FLASH_DEFL_DATA => "FLASH_DEFL_DATA",
        opcode::SPI_FLASH_MD5 => "SPI_FLASH_MD5",
        opcode::GET_SECURITY_INFO => "GET_SECURITY_INFO",
        #[cfg(any(test, feature = "stub"))]
        opcode::READ_FLASH => "READ_FLASH",
        _ => "unknown command",
    }
}

/// The payload of `SYNC`: `07 07 12 20` then 32 times `55`.
pub(crate) const SYNC_DATA: [u8; 36] = {
    let mut data = [0x55; 36];
    data[0] = 0x07;
    data[1] = 0x07;
    data[2] = 0x12;
    data[3] = 0x20;
    data
};

/// A request packet: direction `0x00`, opcode, size, checksum and data.
pub(crate) fn request(opcode: u8, data: &[u8], checksum: u32) -> Vec<u8> {
    let size = u16::try_from(data.len()).unwrap_or(u16::MAX);
    let mut packet = Vec::with_capacity(data.len().saturating_add(8));
    packet.push(0x00);
    packet.push(opcode);
    packet.extend_from_slice(&size.to_le_bytes());
    packet.extend_from_slice(&checksum.to_le_bytes());
    packet.extend_from_slice(data);
    packet
}

/// Little-endian 32-bit words.
pub(crate) fn words(values: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(values.len().saturating_mul(4));
    for value in values {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

/// The payload of `FLASH_BEGIN` and `FLASH_DEFL_BEGIN`; the fifth word is the ROM loader's
/// encryption flag, absent on the ESP32.
pub(crate) fn begin_data(
    size: u32,
    blocks: u32,
    block_size: u32,
    offset: u32,
    encryption_word: bool,
) -> Vec<u8> {
    if encryption_word {
        words(&[size, blocks, block_size, offset, 0])
    } else {
        words(&[size, blocks, block_size, offset])
    }
}

/// The payload of a data block and its checksum (XOR of the data seeded with `0xEF`).
pub(crate) fn block(data: &[u8], sequence: u32) -> (Vec<u8>, u32) {
    let length = u32::try_from(data.len()).unwrap_or(u32::MAX);
    let mut payload = words(&[length, sequence, 0, 0]);
    payload.extend_from_slice(data);
    let checksum = data.iter().fold(0xEF_u8, |sum, byte| sum ^ byte);
    (payload, u32::from(checksum))
}

/// The bytes that end a response of the ROM loader: status, error and two bytes that the backend
/// ignores.
pub(crate) const ROM_STATUS_LENGTH: usize = 4;
/// The bytes that end a response of the flasher stub: status and error.
pub(crate) const STUB_STATUS_LENGTH: usize = 2;

/// A parsed response of the ROM loader or of the flasher stub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Response {
    pub opcode: u8,
    pub value: u32,
    pub data: Vec<u8>,
    /// The first byte of the status. The stub sends a 16-bit code, big-endian, and this is its
    /// high byte: 0 for success, from `0xC0` for a failure.
    pub status: u8,
    /// The second byte of the status. The ROM loader tells the error here. For the stub, it is
    /// the low byte of the code, which is 0.
    pub error: u8,
}

/// The error of the ROM loader for a request that it does not know.
const UNKNOWN_REQUEST: u8 = 0x05;

impl Response {
    /// Whether this answers the request `code`, with a success or with a refusal.
    ///
    /// The ROM loader of the ESP32 does not know `GET_SECURITY_INFO`. It refuses it with the
    /// opcode of `SYNC` and the error `0x05`. A late answer to an earlier `SYNC` has no error.
    pub fn answers(&self, code: u8) -> bool {
        self.opcode == code
            || (code == opcode::GET_SECURITY_INFO
                && self.opcode == opcode::SYNC
                && self.status != 0
                && self.error == UNKNOWN_REQUEST)
    }
}

/// Parses a decoded frame; `None` when it is not a well-formed response. A response ends with
/// `status_length` bytes of status, as [`ROM_STATUS_LENGTH`] and `STUB_STATUS_LENGTH` tell.
pub(crate) fn parse_response(frame: &[u8], status_length: usize) -> Option<Response> {
    if frame.len() < 8usize.checked_add(status_length)? || *frame.first()? != 0x01 {
        return None;
    }
    let size = usize::from(u16::from_le_bytes([*frame.get(2)?, *frame.get(3)?]));
    if size != frame.len().checked_sub(8)? {
        return None;
    }
    let value = u32::from_le_bytes([
        *frame.get(4)?,
        *frame.get(5)?,
        *frame.get(6)?,
        *frame.get(7)?,
    ]);
    let body = frame.get(8..)?;
    let split = body.len().checked_sub(status_length)?;
    Some(Response {
        opcode: *frame.get(1)?,
        value,
        data: body.get(..split)?.to_vec(),
        status: *body.get(split)?,
        error: *body.get(split.checked_add(1)?)?,
    })
}

/// Parses the 32 hexadecimal digits of an `SPI_FLASH_MD5` answer.
pub(crate) fn parse_md5(data: &[u8]) -> Option<[u8; 16]> {
    if data.len() != 32 {
        return None;
    }
    let mut digest = [0_u8; 16];
    for (slot, pair) in digest.iter_mut().zip(data.as_chunks::<2>().0) {
        let [high, low] = pair;
        let high = digit(*high)?;
        let low = digit(*low)?;
        *slot = high << 4 | low;
    }
    Some(digest)
}

fn digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
