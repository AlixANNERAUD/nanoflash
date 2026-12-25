//! The FLIP interface in the configuration descriptor of a device.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use nanoflash_backend::error::Error;
use nanoflash_dfu::request::REQUEST_TIMEOUT;
use nanoflash_layout::transport::{ControlRequest, Recipient, RequestKind, UsbDevice};

use crate::device_error;

/// `bInterfaceClass` of the DFU interface.
pub(crate) const FLIP_CLASS: u8 = 0xfe;
/// `bInterfaceSubClass` of the DFU interface.
pub(crate) const FLIP_SUBCLASS: u8 = 0x01;
/// `bInterfaceProtocol` of the Arduino DFU-mode interface of the FLIP bootloader.
pub(crate) const FLIP_PROTOCOL_MODE: u8 = 0x02;
/// `bInterfaceProtocol` of the Atmel DFU-mode interface of the FLIP bootloader (doc7618).
pub(crate) const FLIP_PROTOCOL_ATMEL: u8 = 0x00;

/// The largest configuration descriptor that the backend reads.
const MAXIMUM_CONFIGURATION: usize = 1024;
/// The length of a configuration descriptor header.
const CONFIGURATION_HEADER: usize = 9;
/// The smallest valid interface descriptor.
const INTERFACE_DESCRIPTOR: usize = 9;

/// The FLIP interface of a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FlipInterface {
    /// The interface number, `bInterfaceNumber`.
    pub(crate) number: u8,
}

/// Reads the configuration descriptor of the device with the standard `GET_DESCRIPTOR`.
///
/// The header bounds the length of the whole descriptor: at least 9 bytes and at most
/// [`MAXIMUM_CONFIGURATION`]. A device that answers another length is refused before the
/// descriptor is allocated again.
pub(crate) async fn read_configuration<D: UsbDevice>(device: &mut D) -> Result<Vec<u8>, Error> {
    let request = ControlRequest {
        kind: RequestKind::Standard,
        recipient: Recipient::Device,
        request: 0x06,
        value: 0x0200,
        index: 0,
    };
    let mut header = [0u8; CONFIGURATION_HEADER];
    let length = device
        .control_in(request, &mut header, REQUEST_TIMEOUT)
        .await
        .map_err(|error| {
            Error::from(error).during(|| String::from("reading the configuration descriptor"))
        })?;
    let total = total_length(header, length)?;
    let mut descriptor = vec![0u8; total];
    let length = device
        .control_in(request, &mut descriptor, REQUEST_TIMEOUT)
        .await
        .map_err(|error| {
            Error::from(error).during(|| String::from("reading the configuration descriptor"))
        })?;
    if length != total {
        return Err(device_error(format!(
            "the configuration descriptor says {total} bytes and the device sent {length}"
        )));
    }
    Ok(descriptor)
}

/// The total length that the header of a configuration descriptor gives, checked against the
/// header itself.
fn total_length(header: [u8; CONFIGURATION_HEADER], length: usize) -> Result<usize, Error> {
    let [declared_length, descriptor_type, low, high, ..] = header;
    if length < CONFIGURATION_HEADER {
        return Err(device_error(format!(
            "the configuration descriptor header has {length} bytes instead of at least {CONFIGURATION_HEADER}"
        )));
    }
    if declared_length < CONFIGURATION_HEADER as u8 || descriptor_type != 2 {
        return Err(device_error(format!(
            "the descriptor header has length {declared_length} and type {descriptor_type}, not a configuration descriptor"
        )));
    }
    let total = usize::from(u16::from_le_bytes([low, high]));
    if !(CONFIGURATION_HEADER..=MAXIMUM_CONFIGURATION).contains(&total) {
        return Err(device_error(format!(
            "the configuration descriptor of the device says {total} bytes, and nanoflash reads {CONFIGURATION_HEADER} to {MAXIMUM_CONFIGURATION}"
        )));
    }
    Ok(total)
}

/// Finds the first FLIP interface (class `fe`, subclass `01`, protocol `02` of the Arduino
/// bootloader or `00` of the Atmel bootloader, alternate setting 0) in the configuration
/// descriptor.
pub(crate) fn find(descriptor: &[u8]) -> Result<FlipInterface, Error> {
    let mut offset = 0usize;
    while let Some(&[length_byte, kind]) = descriptor.get(offset..offset.saturating_add(2)) {
        let length = usize::from(length_byte);
        if length < 2 {
            return Err(device_error(format!(
                "a descriptor at byte {offset} of the configuration descriptor has {length} bytes"
            )));
        }
        let end = offset.checked_add(length).ok_or_else(|| {
            device_error(format!(
                "the descriptor at byte {offset} has the length {length}"
            ))
        })?;
        let Some(body) = descriptor.get(offset..end) else {
            return Err(device_error(format!(
                "a descriptor at byte {offset} of the configuration descriptor has {length} bytes and passes its end"
            )));
        };
        if kind == 4 && length < INTERFACE_DESCRIPTOR {
            return Err(device_error(format!(
                "the interface descriptor at byte {offset} has {length} bytes instead of at least {INTERFACE_DESCRIPTOR}"
            )));
        }
        if let (4, [_, _, number, alternate, _, class, subclass, protocol, ..]) = (kind, body)
            && *alternate == 0
            && *class == FLIP_CLASS
            && *subclass == FLIP_SUBCLASS
            && matches!(*protocol, FLIP_PROTOCOL_MODE | FLIP_PROTOCOL_ATMEL)
        {
            return Ok(FlipInterface { number: *number });
        }
        offset = end;
    }
    if offset != descriptor.len() {
        return Err(device_error(format!(
            "the configuration descriptor ends with {} bytes that do not form a descriptor",
            descriptor.len().saturating_sub(offset)
        )));
    }
    Err(device_error(String::from(
        "the device has no FLIP interface (class fe, subclass 01, protocol 02 or 00, alternate setting 0): it is not in FLIP DFU mode, or it is not an ATmega16U2",
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    /// The configuration descriptor from the capture of the ATmega16U2.
    const CAPTURE: [u8; 27] = [
        9, 2, 27, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 0, 0xfe, 1, 2, 0, 9, 0x21, 3, 0, 0, 0, 0x0c, 0,
        1,
    ];

    #[test]
    fn the_flip_interface_is_found_in_the_capture() {
        assert_eq!(find(&CAPTURE).unwrap(), FlipInterface { number: 0 });
        let mut moved = CAPTURE;
        moved[11] = 2;
        assert_eq!(find(&moved).unwrap(), FlipInterface { number: 2 });
    }

    #[test]
    fn the_atmel_protocol_is_found_too() {
        let mut atmel = CAPTURE;
        atmel[16] = 0;
        assert_eq!(find(&atmel).unwrap(), FlipInterface { number: 0 });
    }

    #[test]
    fn a_device_without_flip_interface_is_refused() {
        let mut runtime = CAPTURE;
        runtime[16] = 1;
        let error = find(&runtime).unwrap_err();
        assert!(error.to_string().contains("no FLIP interface"), "{error}");
        assert!(error.to_string().contains("protocol 02 or 00"), "{error}");
    }

    #[test]
    fn malformed_descriptors_are_refused_without_panicking() {
        let mut empty = CAPTURE;
        empty[9] = 0;
        assert!(find(&empty).unwrap_err().to_string().contains("0 bytes"));
        let mut one = CAPTURE;
        one[9] = 1;
        assert!(find(&one).unwrap_err().to_string().contains("1 bytes"));
        let mut over = CAPTURE;
        over[9] = 40;
        assert!(
            find(&over)
                .unwrap_err()
                .to_string()
                .contains("passes its end")
        );
        let mut short = CAPTURE;
        short[9] = 4;
        assert!(find(&short).unwrap_err().to_string().contains("at least 9"));
        let mut trailing = CAPTURE;
        trailing[0] = 26;
        assert!(
            find(&trailing)
                .unwrap_err()
                .to_string()
                .contains("ends with 1 bytes")
        );
        assert!(
            find(&[])
                .unwrap_err()
                .to_string()
                .contains("no FLIP interface")
        );
    }

    #[test]
    fn the_configuration_length_is_bounded() {
        let mut header = [0u8; 9];
        header[0] = 9;
        header[1] = 2;
        header[2] = 27;
        assert_eq!(total_length(header, 9).unwrap(), 27);
        assert!(
            total_length(header, 4)
                .unwrap_err()
                .to_string()
                .contains("4 bytes")
        );
        header[1] = 3;
        assert!(
            total_length(header, 9)
                .unwrap_err()
                .to_string()
                .contains("type 3")
        );
        header[1] = 2;
        header[2] = 0;
        header[3] = 0x10;
        assert!(
            total_length(header, 9)
                .unwrap_err()
                .to_string()
                .contains("4096 bytes")
        );
        header[2] = 9;
        header[3] = 0;
        header[0] = 8;
        assert!(
            total_length(header, 9)
                .unwrap_err()
                .to_string()
                .contains("length 8")
        );
    }
}
