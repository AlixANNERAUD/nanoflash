//! The descriptors and the strings that FunctionFS needs, made from the descriptors of the
//! simulated device.
//!
//! The kernel answers `GET_DESCRIPTOR` itself. It reads the descriptors of the function once, when
//! the program writes them to the file `ep0` of FunctionFS. This module reads the configuration
//! descriptor of the simulator, which holds the interface descriptors (one for each alternate
//! setting) and the DFU functional descriptor, and writes the two FunctionFS blobs.
//!
//! FunctionFS numbers the strings of the function from 1, in the order of its string table, and
//! the kernel gives each one a global index when it binds the function. The simulator numbers its
//! strings from 4. So `build` replaces each `iInterface` with the position of its string in the
//! table.
//!
//! The format is in `Documentation/usb/functionfs.rst` and in `include/uapi/linux/usb/functionfs.h`
//! of the kernel. The kernel accepts the DFU functional descriptor (type 0x21) in an interface of
//! the class 0xFE and the subclass 0x01 since version 6.12.

use std::fmt;

use nanoflash_layout::transport::{
    ControlRequest, Duration, Recipient, RequestKind, UsbDevice, UsbIdentity,
};
use nanoflash_testing::DfuSimulator;

/// `FUNCTIONFS_DESCRIPTORS_MAGIC_V2`.
const DESCRIPTORS_MAGIC: u32 = 3;
/// `FUNCTIONFS_STRINGS_MAGIC`.
const STRINGS_MAGIC: u32 = 2;
/// `FUNCTIONFS_HAS_FS_DESC`.
const HAS_FULL_SPEED: u32 = 1;
/// `FUNCTIONFS_HAS_HS_DESC`.
const HAS_HIGH_SPEED: u32 = 2;
/// The language of the strings: English (United States).
const LANGUAGE: u16 = 0x0409;
/// `bDescriptorType` of a configuration descriptor.
const CONFIGURATION: u8 = 2;
/// `bDescriptorType` of a string descriptor.
const STRING: u8 = 3;
/// `bDescriptorType` of an interface descriptor.
const INTERFACE: u8 = 4;
/// The length of a configuration descriptor, and of an interface descriptor.
const HEADER_LENGTH: usize = 9;
/// The offset of `iInterface` in an interface descriptor.
const INTERFACE_NAME: usize = 8;
/// How long the simulator takes to answer. It does not wait: the value is for the trait.
const TIMEOUT: Duration = Duration::from_secs(1);

/// What can go wrong when the descriptors are made.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// The bytes are not a configuration descriptor.
    NotConfiguration,
    /// A descriptor is shorter than its length says, or shorter than two bytes.
    Truncated {
        /// The offset of the descriptor in the configuration descriptor.
        offset: usize,
    },
    /// A descriptor refers to a string that the device does not have.
    MissingString(u8),
    /// A string holds the byte 0, which ends a string in the FunctionFS table.
    NulInString(u8),
    /// A blob is longer than the 32-bit length of its header.
    TooLarge,
    /// The simulated device refused a request.
    Device(String),
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotConfiguration => {
                formatter.write_str("the bytes are not a configuration descriptor")
            }
            Error::Truncated { offset } => {
                write!(formatter, "the descriptor at offset {offset} is truncated")
            }
            Error::MissingString(index) => {
                write!(formatter, "the device has no string descriptor {index}")
            }
            Error::NulInString(index) => {
                write!(
                    formatter,
                    "the string descriptor {index} holds a NUL character"
                )
            }
            Error::TooLarge => formatter.write_str("a FunctionFS blob is too large"),
            Error::Device(message) => write!(formatter, "the simulated device failed: {message}"),
        }
    }
}

impl std::error::Error for Error {}

/// The two blobs that the program writes to `ep0`, in this order.
#[derive(Debug, PartialEq, Eq)]
pub struct FunctionFs {
    /// The descriptors for the full speed and the high speed.
    pub descriptors: Vec<u8>,
    /// The string table.
    pub strings: Vec<u8>,
}

/// The identity of the device and its FunctionFS blobs.
#[derive(Debug, PartialEq, Eq)]
pub struct Description {
    /// The vendor, the product and the serial number.
    pub identity: UsbIdentity,
    /// The blobs of the function.
    pub function: FunctionFs,
}

fn byte(bytes: &[u8], index: usize, offset: usize) -> Result<u8, Error> {
    bytes.get(index).copied().ok_or(Error::Truncated { offset })
}

fn length(value: usize) -> Result<u32, Error> {
    u32::try_from(value).map_err(|_| Error::TooLarge)
}

/// Makes the FunctionFS blobs from a configuration descriptor. `string` gives the text of the
/// string descriptor with this index.
pub fn build(
    configuration: &[u8],
    mut string: impl FnMut(u8) -> Option<String>,
) -> Result<FunctionFs, Error> {
    let header = usize::from(byte(configuration, 0, 0)?);
    if byte(configuration, 1, 0)? != CONFIGURATION || header < HEADER_LENGTH {
        return Err(Error::NotConfiguration);
    }
    let total = usize::from(u16::from_le_bytes([
        byte(configuration, 2, 0)?,
        byte(configuration, 3, 0)?,
    ]));
    let body = configuration
        .get(header..total)
        .ok_or(Error::Truncated { offset: 0 })?;

    let mut descriptors = Vec::with_capacity(body.len());
    // The indexes of the strings that the device gave, in the order of the table.
    let mut originals: Vec<u8> = Vec::new();
    let mut count = 0u32;
    let mut offset = 0usize;
    while offset < body.len() {
        let at = header.saturating_add(offset);
        let size = usize::from(byte(body, offset, at)?);
        let end = offset.saturating_add(size);
        let mut descriptor = body
            .get(offset..end)
            .filter(|_| size >= 2)
            .ok_or(Error::Truncated { offset: at })?
            .to_vec();
        if descriptor.get(1) == Some(&INTERFACE) && size == HEADER_LENGTH {
            let original = byte(&descriptor, INTERFACE_NAME, at)?;
            if original != 0 {
                let position = match originals.iter().position(|known| *known == original) {
                    Some(position) => position,
                    None => {
                        originals.push(original);
                        originals.len() - 1
                    }
                };
                let position = u8::try_from(position + 1).map_err(|_| Error::TooLarge)?;
                if let Some(name) = descriptor.get_mut(INTERFACE_NAME) {
                    *name = position;
                }
            }
        }
        descriptors.extend_from_slice(&descriptor);
        count = count.checked_add(1).ok_or(Error::TooLarge)?;
        offset = end;
    }

    // The function has no endpoint, so the descriptors of the two speeds are the same.
    let mut blob = Vec::new();
    let blob_length = length(
        12usize
            .saturating_add(8)
            .saturating_add(descriptors.len().saturating_mul(2)),
    )?;
    blob.extend(DESCRIPTORS_MAGIC.to_le_bytes());
    blob.extend(blob_length.to_le_bytes());
    blob.extend((HAS_FULL_SPEED | HAS_HIGH_SPEED).to_le_bytes());
    blob.extend(count.to_le_bytes());
    blob.extend(count.to_le_bytes());
    blob.extend_from_slice(&descriptors);
    blob.extend_from_slice(&descriptors);

    let mut texts = Vec::with_capacity(originals.len());
    for original in &originals {
        let text = string(*original).ok_or(Error::MissingString(*original))?;
        if text.contains('\0') {
            return Err(Error::NulInString(*original));
        }
        texts.push(text);
    }
    let strings = string_table(&texts)?;
    Ok(FunctionFs {
        descriptors: blob,
        strings,
    })
}

/// The FunctionFS string table with one language. A table without a string has no language.
fn string_table(texts: &[String]) -> Result<Vec<u8>, Error> {
    let mut body = Vec::new();
    if !texts.is_empty() {
        body.extend(LANGUAGE.to_le_bytes());
        for text in texts {
            body.extend_from_slice(text.as_bytes());
            body.push(0);
        }
    }
    let mut table = Vec::new();
    table.extend(STRINGS_MAGIC.to_le_bytes());
    table.extend(length(body.len().saturating_add(16))?.to_le_bytes());
    table.extend(length(texts.len())?.to_le_bytes());
    table.extend(u32::from(!texts.is_empty()).to_le_bytes());
    table.extend(body);
    Ok(table)
}

/// The text of a string descriptor: UTF-16 after a length and a type.
pub fn decode_string(descriptor: &[u8]) -> Option<String> {
    let size = usize::from(*descriptor.first()?);
    if *descriptor.get(1)? != STRING || size < 2 {
        return None;
    }
    let units: Vec<u16> = descriptor
        .get(2..size.min(descriptor.len()))?
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    String::from_utf16(&units).ok()
}

/// Reads the descriptors of the device that is on the bus of the simulator now.
pub fn describe(simulator: &DfuSimulator) -> Result<Description, Error> {
    let mut device = simulator.device();
    let mut read = |value: u16, size: usize| -> Option<Vec<u8>> {
        let request = ControlRequest {
            kind: RequestKind::Standard,
            recipient: Recipient::Device,
            request: 6,
            value,
            index: 0x0409,
        };
        let mut buffer = vec![0u8; size];
        let received = pollster::block_on(device.control_in(request, &mut buffer, TIMEOUT)).ok()?;
        buffer.truncate(received);
        Some(buffer)
    };
    let configuration = read(u16::from(CONFIGURATION) << 8, 1024)
        .ok_or_else(|| Error::Device("GET_DESCRIPTOR of the configuration".to_string()))?;
    let function = build(&configuration, |index| {
        let descriptor = read(u16::from(STRING) << 8 | u16::from(index), 255)?;
        decode_string(&descriptor)
    })?;
    Ok(Description {
        identity: device_identity(simulator),
        function,
    })
}

fn device_identity(simulator: &DfuSimulator) -> UsbIdentity {
    simulator.device().identity()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanoflash_testing::DfuConfiguration;

    fn word(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn the_stm32_has_five_descriptors_and_four_strings() {
        let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
        let description = describe(&simulator).unwrap();
        assert_eq!(description.identity.vendor, 0x0483);
        assert_eq!(description.identity.product, 0xdf11);
        let blob = &description.function.descriptors;
        assert_eq!(word(blob, 0), 3);
        assert_eq!(word(blob, 4) as usize, blob.len());
        assert_eq!(word(blob, 8), 3);
        // Four interface descriptors (the alternate settings) and the functional descriptor.
        assert_eq!(word(blob, 12), 5);
        assert_eq!(word(blob, 16), 5);
        let one_speed = (blob.len() - 20) / 2;
        assert_eq!(one_speed, 4 * 9 + 9);
        assert_eq!(blob[20..20 + one_speed], blob[20 + one_speed..]);
        // The interfaces are fe/01/02 with the alternate settings 0 to 3 and the names 1 to 4.
        for alternate in 0..4usize {
            let at = 20 + alternate * 9;
            assert_eq!(
                blob[at..at + 9],
                [9, 4, 0, alternate as u8, 0, 0xfe, 1, 2, alternate as u8 + 1]
            );
        }
        // The functional descriptor: bitWillDetach is set, 255 ms, blocks of 2048 bytes, DFU 1.1a.
        assert_eq!(
            blob[20 + 36..20 + 45],
            [9, 0x21, 0x0b, 0xff, 0x00, 0x00, 0x08, 0x1a, 0x01]
        );
    }

    #[test]
    fn the_string_table_holds_the_layout_strings_in_the_order_of_the_interfaces() {
        let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
        let table = describe(&simulator).unwrap().function.strings;
        assert_eq!(word(&table, 0), 2);
        assert_eq!(word(&table, 4) as usize, table.len());
        assert_eq!(word(&table, 8), 4);
        assert_eq!(word(&table, 12), 1);
        assert_eq!(table[16..18], [0x09, 0x04]);
        let texts: Vec<&str> = table[18..]
            .split(|byte| *byte == 0)
            .take(4)
            .map(|text| std::str::from_utf8(text).unwrap())
            .collect();
        assert_eq!(
            texts[0],
            "@Internal Flash  /0x08000000/04*016Kg,01*064Kg,03*128Kg"
        );
        assert!(texts[1].starts_with("@Option Bytes"));
        assert!(texts[2].starts_with("@OTP Memory"));
        assert!(texts[3].starts_with("@Device Feature"));
        // Each string ends with the byte 0, and nothing follows the last one.
        assert_eq!(table.last(), Some(&0));
        assert_eq!(
            table.len(),
            18 + texts.iter().map(|text| text.len() + 1).sum::<usize>()
        );
    }

    #[test]
    fn an_application_has_one_interface_and_no_string() {
        let simulator = DfuSimulator::new(DfuConfiguration::stm32f411().in_runtime_mode());
        let description = describe(&simulator).unwrap();
        assert_eq!(description.identity.product, 0x5740);
        let blob = &description.function.descriptors;
        assert_eq!(word(blob, 12), 2);
        assert_eq!(blob[20..29], [9, 4, 0, 0, 0, 0xfe, 1, 1, 0]);
        // A table without a string has no language.
        assert_eq!(
            description.function.strings,
            [2, 0, 0, 0, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
    }

    #[test]
    fn a_device_without_names_gives_a_table_that_the_kernel_accepts() {
        let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1());
        let description = describe(&simulator).unwrap();
        // The simulator gives the DFU 1.1 device one setting, named "Firmware".
        assert_eq!(word(&description.function.descriptors, 12), 2);
        assert_eq!(word(&description.function.strings, 8), 1);
        assert_eq!(
            &description.function.strings[18..],
            b"Firmware\0".as_slice()
        );
    }

    #[test]
    fn bad_descriptors_are_errors_and_not_panics() {
        let none = |_| None;
        assert_eq!(build(&[], none), Err(Error::Truncated { offset: 0 }));
        assert_eq!(
            build(&[9, 4, 9, 0, 1, 1, 0, 0x80, 0x32], none),
            Err(Error::NotConfiguration)
        );
        // The total length is longer than the bytes.
        assert_eq!(
            build(&[9, 2, 20, 0, 1, 1, 0, 0x80, 0x32], none),
            Err(Error::Truncated { offset: 0 })
        );
        // A descriptor of one byte, and one that is longer than the rest.
        let header = [9, 2, 11, 0, 1, 1, 0, 0x80, 0x32];
        let one = [header.as_slice(), &[1, 0]].concat();
        assert_eq!(build(&one, none), Err(Error::Truncated { offset: 9 }));
        let two = [header.as_slice(), &[5, 0]].concat();
        assert_eq!(build(&two, none), Err(Error::Truncated { offset: 9 }));
        // An interface that names a string that the device does not have.
        let interface = [9, 4, 0, 0, 0, 0xfe, 1, 2, 7];
        let named = [&[9, 2, 18, 0, 1, 1, 0, 0x80, 0x32][..], &interface].concat();
        assert_eq!(build(&named, none), Err(Error::MissingString(7)));
        assert_eq!(
            build(&named, |_| Some("a\0b".to_string())),
            Err(Error::NulInString(7))
        );
    }

    #[test]
    fn a_string_descriptor_is_decoded_from_utf16() {
        assert_eq!(
            decode_string(&[8, 3, b'D', 0, b'F', 0, b'U', 0]),
            Some("DFU".to_string())
        );
        assert_eq!(decode_string(&[4, 2, 0, 0]), None);
        assert_eq!(decode_string(&[]), None);
        assert_eq!(decode_string(&[8, 3, b'D', 0]), Some("D".to_string()));
    }
}
