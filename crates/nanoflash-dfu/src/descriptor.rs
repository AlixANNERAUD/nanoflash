// Descriptor layouts and values from the USB 2.0 specification (chapter 9) and from the USB-IF
// "Device Firmware Upgrade 1.1" specification, and from observing dfu-util (GPL-2.0-or-later);
// behaviour references only, no code is taken from any of them.

//! The descriptors of a DFU device: the walk of a configuration descriptor, the DFU functional
//! descriptor, the alternate settings and the string descriptors that name them.
//!
//! Every function reads bytes that a device sent. None of them panics, indexes without a check or
//! allocates more than a constant allows, whatever the bytes are.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

/// `bInterfaceClass` of every DFU interface (application specific).
pub const DFU_CLASS: u8 = 0xfe;
/// `bInterfaceSubClass` of every DFU interface.
pub const DFU_SUBCLASS: u8 = 0x01;
/// `bInterfaceProtocol` of the run-time interface of an application.
pub const PROTOCOL_RUNTIME: u8 = 0x01;
/// `bInterfaceProtocol` of the interface of the DFU mode.
pub const PROTOCOL_DFU_MODE: u8 = 0x02;

/// `bcdDFUVersion` of DfuSe, the extension of STMicroelectronics.
pub const VERSION_DFUSE: u16 = 0x011a;

/// The number of DFU interfaces that the parser keeps. A device has one in practice.
pub const MAXIMUM_INTERFACES: usize = 4;
/// The number of alternate settings that the parser keeps for all DFU interfaces together. The
/// system bootloader of an STM32 chip has up to 6 (flash, option bytes, OTP, features, ...).
pub const MAXIMUM_ALTERNATES: usize = 16;

const TYPE_CONFIGURATION: u8 = 0x02;
const TYPE_STRING: u8 = 0x03;
const TYPE_INTERFACE: u8 = 0x04;
const TYPE_DFU_FUNCTIONAL: u8 = 0x21;

const CONFIGURATION_LENGTH: usize = 9;
// A DFU 1.0 descriptor has 7 bytes: it has no `bcdDFUVersion`.
const FUNCTIONAL_LENGTH: usize = 7;

/// Why bytes of a device are not a descriptor that this crate accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DescriptorError {
    /// The configuration descriptor is shorter than its header or than `wTotalLength` says.
    TruncatedConfiguration,
    /// The first descriptor is not a configuration descriptor.
    NotAConfiguration,
    /// A descriptor has a length that is too short for its type or that reaches past the end.
    BadLength {
        /// The offset of the descriptor in the configuration descriptor.
        offset: usize,
    },
    /// Two alternate settings of one interface have the same number.
    DuplicateAlternate {
        /// `bInterfaceNumber`.
        interface: u8,
        /// `bAlternateSetting`.
        alternate: u8,
    },
    /// The device has more DFU interfaces or alternate settings than this crate keeps.
    TooMany,
    /// A string descriptor is not valid.
    BadString,
}

impl fmt::Display for DescriptorError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DescriptorError::TruncatedConfiguration => {
                formatter.write_str("the configuration descriptor is cut short")
            }
            DescriptorError::NotAConfiguration => {
                formatter.write_str("the descriptor is not a configuration descriptor")
            }
            DescriptorError::BadLength { offset } => {
                write!(
                    formatter,
                    "a descriptor at offset {offset} has a bad length"
                )
            }
            DescriptorError::DuplicateAlternate {
                interface,
                alternate,
            } => write!(
                formatter,
                "interface {interface} lists the alternate setting {alternate} twice"
            ),
            DescriptorError::TooMany => {
                formatter.write_str("the device has too many DFU interfaces or alternate settings")
            }
            DescriptorError::BadString => formatter.write_str("a string descriptor is not valid"),
        }
    }
}

/// The DFU functional descriptor of an interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Functional {
    /// `bmAttributes`.
    pub attributes: u8,
    /// `wDetachTimeOut`: how long, in milliseconds, the device waits for a bus reset after a
    /// detach request.
    pub detach_timeout: u16,
    /// `wTransferSize`: the number of bytes that the device takes in one data block.
    pub transfer_size: u16,
    /// `bcdDFUVersion`: `0x0110` for DFU 1.1, `0x011a` for DfuSe, `0x0100` when the descriptor
    /// is the 7-byte one of DFU 1.0.
    pub version: u16,
}

impl Functional {
    /// `bitCanDnload`: the device takes a download.
    pub fn can_download(&self) -> bool {
        self.attributes & 0x01 != 0
    }

    /// `bitCanUpload`: the host can read the flash back.
    pub fn can_upload(&self) -> bool {
        self.attributes & 0x02 != 0
    }

    /// `bitManifestTolerant`: the device answers requests while it manifests a download. Another
    /// device goes to the state `dfuMANIFEST-WAIT-RESET` and waits for a bus reset.
    pub fn manifestation_tolerant(&self) -> bool {
        self.attributes & 0x04 != 0
    }

    /// `bitWillDetach`: the device detaches by itself after a detach request. Another device
    /// waits for a bus reset.
    pub fn will_detach(&self) -> bool {
        self.attributes & 0x08 != 0
    }

    /// Whether the device speaks DfuSe.
    pub fn is_dfuse(&self) -> bool {
        self.version == VERSION_DFUSE
    }
}

/// One alternate setting of a DFU interface. A DfuSe device has one for each memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Alternate {
    /// `bAlternateSetting`.
    pub setting: u8,
    /// `iInterface`: the index of the string descriptor that names the setting; 0 for none.
    pub name_index: u8,
}

/// One DFU interface of a configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DfuInterface {
    /// `bInterfaceNumber`.
    pub number: u8,
    /// `bInterfaceProtocol`: [`PROTOCOL_RUNTIME`] or [`PROTOCOL_DFU_MODE`], or another value
    /// that a device made up.
    pub protocol: u8,
    /// The alternate settings, in the order of the descriptor.
    pub alternates: Vec<Alternate>,
    /// The functional descriptor of the interface.
    pub functional: Functional,
}

impl DfuInterface {
    /// Whether this is the run-time interface of an application.
    pub fn is_runtime(&self) -> bool {
        self.protocol == PROTOCOL_RUNTIME
    }

    /// Whether this is the interface of the DFU mode.
    pub fn is_dfu_mode(&self) -> bool {
        self.protocol == PROTOCOL_DFU_MODE
    }
}

/// The total length of a configuration descriptor, from its first 9 bytes. The host asks for 9
/// bytes first, then for this many.
pub fn total_length(header: &[u8]) -> Result<u16, DescriptorError> {
    match header {
        [length, kind, total_low, total_high, ..]
            if usize::from(*length) >= CONFIGURATION_LENGTH && *kind == TYPE_CONFIGURATION =>
        {
            Ok(u16::from_le_bytes([*total_low, *total_high]))
        }
        [_, kind, ..] if *kind != TYPE_CONFIGURATION => Err(DescriptorError::NotAConfiguration),
        [] | [_] => Err(DescriptorError::TruncatedConfiguration),
        _ => Err(DescriptorError::BadLength { offset: 0 }),
    }
}

/// What the walk of a descriptor keeps about the interface that it is in.
struct Open {
    number: u8,
    protocol: u8,
    alternates: Vec<Alternate>,
    functional: Option<Functional>,
}

/// Reads a whole configuration descriptor and returns its DFU interfaces: the interfaces with
/// the class [`DFU_CLASS`] and the subclass [`DFU_SUBCLASS`] that have a functional descriptor.
///
/// A DFU interface without a functional descriptor is not usable and is left out. The functional
/// descriptor of an interface can follow any of its alternate settings.
pub fn parse_configuration(bytes: &[u8]) -> Result<Vec<DfuInterface>, DescriptorError> {
    let total = usize::from(total_length(bytes)?);
    if total < CONFIGURATION_LENGTH || bytes.len() < total {
        return Err(DescriptorError::TruncatedConfiguration);
    }
    let bytes = bytes
        .get(..total)
        .ok_or(DescriptorError::TruncatedConfiguration)?;
    let mut interfaces: Vec<Open> = Vec::new();
    let mut alternates = 0usize;
    // The index in `interfaces` of the DFU interface that the last interface descriptor started.
    let mut current: Option<usize> = None;
    let mut offset = 0usize;
    while offset < bytes.len() {
        let rest = bytes.get(offset..).unwrap_or_default();
        let length = usize::from(rest.first().copied().unwrap_or(0));
        let kind = rest.get(1).copied().unwrap_or(0);
        let Some(descriptor) = rest.get(..length).filter(|_| length >= 2) else {
            return Err(DescriptorError::BadLength { offset });
        };
        match kind {
            TYPE_INTERFACE => {
                let [
                    _,
                    _,
                    number,
                    alternate,
                    _,
                    class,
                    subclass,
                    protocol,
                    name_index,
                    ..,
                ] = *descriptor
                else {
                    return Err(DescriptorError::BadLength { offset });
                };
                current = None;
                if class == DFU_CLASS && subclass == DFU_SUBCLASS {
                    alternates = alternates
                        .checked_add(1)
                        .filter(|count| *count <= MAXIMUM_ALTERNATES)
                        .ok_or(DescriptorError::TooMany)?;
                    let position = match interfaces.iter().position(|open| open.number == number) {
                        Some(position) => position,
                        None => {
                            if interfaces.len() >= MAXIMUM_INTERFACES {
                                return Err(DescriptorError::TooMany);
                            }
                            interfaces.push(Open {
                                number,
                                protocol,
                                alternates: Vec::new(),
                                functional: None,
                            });
                            interfaces.len() - 1
                        }
                    };
                    if let Some(open) = interfaces.get_mut(position) {
                        if open
                            .alternates
                            .iter()
                            .any(|known| known.setting == alternate)
                        {
                            return Err(DescriptorError::DuplicateAlternate {
                                interface: number,
                                alternate,
                            });
                        }
                        open.alternates.push(Alternate {
                            setting: alternate,
                            name_index,
                        });
                    }
                    current = Some(position);
                }
            }
            TYPE_DFU_FUNCTIONAL => {
                if length < FUNCTIONAL_LENGTH {
                    return Err(DescriptorError::BadLength { offset });
                }
                if let Some(open) = current.and_then(|position| interfaces.get_mut(position)) {
                    let word = |at: usize| {
                        let pair = descriptor.get(at..at.saturating_add(2))?;
                        Some(u16::from_le_bytes([*pair.first()?, *pair.get(1)?]))
                    };
                    open.functional = Some(Functional {
                        attributes: descriptor.get(2).copied().unwrap_or(0),
                        detach_timeout: word(3).unwrap_or(0),
                        transfer_size: word(5).unwrap_or(0),
                        version: word(7).unwrap_or(0x0100),
                    });
                }
            }
            _ => {}
        }
        offset = offset
            .checked_add(length)
            .ok_or(DescriptorError::BadLength { offset })?;
    }
    Ok(interfaces
        .into_iter()
        .filter_map(|open| {
            Some(DfuInterface {
                number: open.number,
                protocol: open.protocol,
                alternates: open.alternates,
                functional: open.functional?,
            })
        })
        .collect())
}

/// The text of a string descriptor, in the encoding that USB uses (UTF-16, little endian).
/// An unpaired surrogate becomes U+FFFD.
pub fn parse_string(bytes: &[u8]) -> Result<String, DescriptorError> {
    let [length, kind, ..] = *bytes else {
        return Err(DescriptorError::BadString);
    };
    let length = usize::from(length);
    let payload = bytes
        .get(2..length)
        .filter(|_| kind == TYPE_STRING && length >= 2)
        .ok_or(DescriptorError::BadString)?;
    let (pairs, _) = payload.as_chunks::<2>();
    let units = pairs.iter().map(|pair| u16::from_le_bytes(*pair));
    Ok(char::decode_utf16(units)
        .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect())
}

/// The first language identifier of the string descriptor 0, which lists the languages of the
/// device. `None` when the descriptor lists none.
pub fn first_language(bytes: &[u8]) -> Result<Option<u16>, DescriptorError> {
    let [length, kind, ..] = *bytes else {
        return Err(DescriptorError::BadString);
    };
    let length = usize::from(length);
    let payload = bytes
        .get(2..length)
        .filter(|_| kind == TYPE_STRING && length >= 2)
        .ok_or(DescriptorError::BadString)?;
    Ok(match payload {
        [low, high, ..] => Some(u16::from_le_bytes([*low, *high])),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// The configuration descriptor of the system bootloader of an STM32F411: four alternate
    /// settings and one functional descriptor after the last one.
    fn stm32() -> Vec<u8> {
        let mut bytes = vec![9, 2, 0, 0, 1, 1, 0, 0x80, 0x32];
        for alternate in 0..4u8 {
            bytes.extend([9, 4, 0, alternate, 0, 0xfe, 1, 2, 4 + alternate]);
        }
        // attributes 0x0b (download, upload, will detach), detach 255 ms, transfer 2048, DfuSe.
        bytes.extend([9, 0x21, 0x0b, 0xff, 0x00, 0x00, 0x08, 0x1a, 0x01]);
        let total = u16::try_from(bytes.len()).unwrap().to_le_bytes();
        bytes[2] = total[0];
        bytes[3] = total[1];
        bytes
    }

    #[test]
    fn reads_the_interfaces_of_an_stm32_bootloader() {
        let bytes = stm32();
        let interfaces = parse_configuration(&bytes).unwrap();
        assert_eq!(interfaces.len(), 1);
        let interface = &interfaces[0];
        assert_eq!(interface.number, 0);
        assert!(interface.is_dfu_mode() && !interface.is_runtime());
        assert_eq!(
            interface.alternates,
            (0..4)
                .map(|setting| Alternate {
                    setting,
                    name_index: 4 + setting
                })
                .collect::<Vec<_>>()
        );
        let functional = interface.functional;
        assert!(functional.can_download() && functional.can_upload());
        assert!(functional.will_detach() && !functional.manifestation_tolerant());
        assert!(functional.is_dfuse());
        assert_eq!(functional.detach_timeout, 255);
        assert_eq!(functional.transfer_size, 2048);
    }

    #[test]
    fn the_functional_descriptor_can_follow_the_first_alternate_setting() {
        let mut bytes = vec![9, 2, 0, 0, 1, 1, 0, 0x80, 0x32];
        bytes.extend([9, 4, 3, 0, 0, 0xfe, 1, 1, 0]);
        bytes.extend([9, 0x21, 0x07, 0x64, 0x00, 0x40, 0x00, 0x10, 0x01]);
        bytes.extend([9, 4, 3, 1, 0, 0xfe, 1, 1, 0]);
        let total = u16::try_from(bytes.len()).unwrap().to_le_bytes();
        (bytes[2], bytes[3]) = (total[0], total[1]);
        let interfaces = parse_configuration(&bytes).unwrap();
        assert_eq!(interfaces[0].alternates.len(), 2);
        assert!(interfaces[0].is_runtime());
        assert!(interfaces[0].functional.manifestation_tolerant());
        assert!(!interfaces[0].functional.is_dfuse());
    }

    #[test]
    fn a_descriptor_of_dfu_1_0_has_no_version() {
        let mut bytes = vec![9, 2, 0, 0, 1, 1, 0, 0x80, 0x32];
        bytes.extend([9, 4, 0, 0, 0, 0xfe, 1, 2, 0]);
        bytes.extend([7, 0x21, 0x01, 0x00, 0x00, 0x40, 0x00]);
        let total = u16::try_from(bytes.len()).unwrap().to_le_bytes();
        (bytes[2], bytes[3]) = (total[0], total[1]);
        assert_eq!(
            parse_configuration(&bytes).unwrap()[0].functional.version,
            0x0100
        );
    }

    #[test]
    fn other_interfaces_and_descriptors_are_skipped() {
        let mut bytes = vec![9, 2, 0, 0, 2, 1, 0, 0x80, 0x32];
        // A CDC interface with an endpoint, then a DFU interface without a functional descriptor.
        bytes.extend([9, 4, 0, 0, 1, 2, 2, 0, 0, 7, 5, 0x81, 3, 8, 0, 10]);
        bytes.extend([9, 4, 1, 0, 0, 0xfe, 1, 2, 0]);
        let total = u16::try_from(bytes.len()).unwrap().to_le_bytes();
        (bytes[2], bytes[3]) = (total[0], total[1]);
        assert!(parse_configuration(&bytes).unwrap().is_empty());
    }

    fn with_total(mut bytes: Vec<u8>) -> Vec<u8> {
        let total = u16::try_from(bytes.len()).unwrap().to_le_bytes();
        (bytes[2], bytes[3]) = (total[0], total[1]);
        bytes
    }

    #[test]
    fn hostile_configurations_give_errors() {
        // Shorter than the header, and a first descriptor of another type.
        assert_eq!(
            parse_configuration(&[]),
            Err(DescriptorError::TruncatedConfiguration)
        );
        assert_eq!(
            parse_configuration(&[9, 1, 0, 0, 0, 0, 0, 0, 0]),
            Err(DescriptorError::NotAConfiguration)
        );
        // `wTotalLength` is more than the bytes that arrived, or less than the header.
        let mut long = stm32();
        long.truncate(20);
        assert_eq!(
            parse_configuration(&long),
            Err(DescriptorError::TruncatedConfiguration)
        );
        assert_eq!(
            parse_configuration(&[9, 2, 4, 0, 0, 0, 0, 0, 0]),
            Err(DescriptorError::TruncatedConfiguration)
        );
        // A descriptor of length 0 or 1 would stop the walk; one that reaches past the end too.
        for length in [0u8, 1, 200] {
            let bytes =
                with_total([vec![9, 2, 0, 0, 1, 1, 0, 0x80, 0x32], vec![length, 4, 0, 0]].concat());
            assert_eq!(
                parse_configuration(&bytes),
                Err(DescriptorError::BadLength { offset: 9 })
            );
        }
        // An interface descriptor and a functional descriptor that are too short.
        let short_interface =
            with_total([vec![9, 2, 0, 0, 1, 1, 0, 0x80, 0x32], vec![5, 4, 0, 0, 0]].concat());
        assert_eq!(
            parse_configuration(&short_interface),
            Err(DescriptorError::BadLength { offset: 9 })
        );
        let short_functional = with_total(
            [
                vec![9, 2, 0, 0, 1, 1, 0, 0x80, 0x32],
                vec![9, 4, 0, 0, 0, 0xfe, 1, 2, 0],
                vec![5, 0x21, 0, 0, 0],
            ]
            .concat(),
        );
        assert_eq!(
            parse_configuration(&short_functional),
            Err(DescriptorError::BadLength { offset: 18 })
        );
    }

    #[test]
    fn counts_are_bounded() {
        let header = vec![9, 2, 0, 0, 1, 1, 0, 0x80, 0x32];
        // Too many alternate settings of one interface.
        let mut bytes = header.clone();
        for alternate in 0..=u8::try_from(MAXIMUM_ALTERNATES).unwrap() {
            bytes.extend([9, 4, 0, alternate, 0, 0xfe, 1, 2, 0]);
        }
        assert_eq!(
            parse_configuration(&with_total(bytes)),
            Err(DescriptorError::TooMany)
        );
        // Too many interfaces.
        let mut bytes = header.clone();
        for number in 0..=u8::try_from(MAXIMUM_INTERFACES).unwrap() {
            bytes.extend([9, 4, number, 0, 0, 0xfe, 1, 2, 0]);
        }
        assert_eq!(
            parse_configuration(&with_total(bytes)),
            Err(DescriptorError::TooMany)
        );
        // The same alternate setting twice.
        let mut bytes = header;
        bytes.extend([9, 4, 0, 1, 0, 0xfe, 1, 2, 0, 9, 4, 0, 1, 0, 0xfe, 1, 2, 0]);
        assert_eq!(
            parse_configuration(&with_total(bytes)),
            Err(DescriptorError::DuplicateAlternate {
                interface: 0,
                alternate: 1
            })
        );
    }

    #[test]
    fn no_slice_of_bytes_makes_the_walk_panic() {
        // Every prefix of a good descriptor, and the descriptor with each byte replaced by each
        // of a few extreme values, gives a result and never a panic.
        let good = stm32();
        for end in 0..=good.len() {
            let _ = parse_configuration(&good[..end]);
        }
        for position in 0..good.len() {
            for value in [0u8, 1, 2, 8, 9, 0x21, 0x7f, 0xff] {
                let mut bytes = good.clone();
                bytes[position] = value;
                let _ = parse_configuration(&bytes);
            }
        }
    }

    #[test]
    fn the_total_length_comes_from_the_header() {
        assert_eq!(
            total_length(&stm32()[..9]),
            Ok(u16::try_from(stm32().len()).unwrap())
        );
        assert_eq!(
            total_length(&[9]),
            Err(DescriptorError::TruncatedConfiguration)
        );
        assert_eq!(
            total_length(&[9, 2, 1]),
            Err(DescriptorError::BadLength { offset: 0 })
        );
        assert_eq!(
            total_length(&[9, 4, 0, 0, 0, 0]),
            Err(DescriptorError::NotAConfiguration)
        );
    }

    #[test]
    fn strings_are_utf16() {
        let mut bytes = vec![0, 3];
        for unit in "@Internal Flash /0x08000000/04*016Kg".encode_utf16() {
            bytes.extend(unit.to_le_bytes());
        }
        bytes[0] = u8::try_from(bytes.len()).unwrap();
        assert_eq!(
            parse_string(&bytes).unwrap(),
            "@Internal Flash /0x08000000/04*016Kg"
        );
        // An unpaired surrogate, an odd last byte, a length past the end, and the wrong type.
        assert_eq!(parse_string(&[4, 3, 0x00, 0xd8]).unwrap(), "\u{fffd}");
        assert_eq!(parse_string(&[5, 3, 0x41, 0x00, 0x42]).unwrap(), "A");
        assert_eq!(
            parse_string(&[10, 3, 0x41, 0x00]),
            Err(DescriptorError::BadString)
        );
        assert_eq!(
            parse_string(&[4, 4, 0x41, 0x00]),
            Err(DescriptorError::BadString)
        );
        assert_eq!(parse_string(&[1, 3]), Err(DescriptorError::BadString));
        assert_eq!(parse_string(&[]), Err(DescriptorError::BadString));
        assert_eq!(parse_string(&[2, 3]).unwrap(), "");
    }

    #[test]
    fn the_first_language_is_the_first_identifier() {
        assert_eq!(first_language(&[4, 3, 0x09, 0x04]), Ok(Some(0x0409)));
        assert_eq!(first_language(&[2, 3]), Ok(None));
        assert_eq!(first_language(&[3, 3, 9]), Ok(None));
        assert_eq!(first_language(&[9, 3]), Err(DescriptorError::BadString));
        assert_eq!(first_language(&[]), Err(DescriptorError::BadString));
    }
}
