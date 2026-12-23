//! The PICOBOOT interface in the configuration descriptor of a device.
//!
//! The boot ROM may put the interface at another number, or drop it (the OTP of the chip can
//! disable it), so the engine finds it by its class and finds its endpoints by their direction.

use alloc::format;
use alloc::string::String;
use alloc::vec;

use nanoflash_layout::transport::{ControlRequest, Recipient, RequestKind, UsbDevice};

use crate::device_error;
use crate::link::STATUS_TIMEOUT;
use nanoflash_backend::error::Error;

/// `bInterfaceClass` of the PICOBOOT interface: specific to the vendor.
pub const PICOBOOT_CLASS: u8 = 0xff;
/// `bInterfaceSubClass` of the PICOBOOT interface.
pub const PICOBOOT_SUBCLASS: u8 = 0x00;
/// `bInterfaceProtocol` of the PICOBOOT interface.
pub const PICOBOOT_PROTOCOL: u8 = 0x00;

/// The largest configuration descriptor that the engine reads. The boot ROM has 55 bytes.
const MAXIMUM_CONFIGURATION: usize = 1024;

/// The PICOBOOT interface and the addresses of its bulk endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PicobootInterface {
    pub number: u8,
    pub out: u8,
    pub into: u8,
}

/// Reads the configuration descriptor of the device with `GET_DESCRIPTOR`.
pub(crate) async fn read_configuration<D: UsbDevice>(
    device: &mut D,
) -> Result<alloc::vec::Vec<u8>, Error> {
    let request = ControlRequest {
        kind: RequestKind::Standard,
        recipient: Recipient::Device,
        request: 0x06,
        value: 0x0200,
        index: 0,
    };
    let mut header = [0u8; 9];
    let length = device
        .control_in(request, &mut header, STATUS_TIMEOUT)
        .await?;
    let [_, _, low, high, ..] = header;
    let total = if length >= 4 {
        usize::from(u16::from_le_bytes([low, high]))
    } else {
        0
    };
    if !(9..=MAXIMUM_CONFIGURATION).contains(&total) {
        return Err(device_error(format!(
            "the configuration descriptor of the device says {total} bytes, and nanoflash reads 9 to {MAXIMUM_CONFIGURATION}"
        )));
    }
    let mut descriptor = vec![0u8; total];
    let length = device
        .control_in(request, &mut descriptor, STATUS_TIMEOUT)
        .await?;
    descriptor.truncate(length);
    Ok(descriptor)
}

/// Finds the first PICOBOOT interface (class `ff`, subclass `00`, protocol `00`, alternate setting
/// 0) and its bulk OUT and IN endpoints.
pub(crate) fn find(descriptor: &[u8]) -> Result<PicobootInterface, Error> {
    let mut offset = 0usize;
    let mut current: Option<u8> = None;
    let mut found: Option<u8> = None;
    let (mut out, mut into) = (None, None);
    while let Some(&[length, kind]) = descriptor.get(offset..offset.saturating_add(2)) {
        let length = usize::from(length);
        let Some(body) = descriptor.get(offset..offset.saturating_add(length)) else {
            return Err(device_error(format!(
                "a descriptor at byte {offset} of the configuration descriptor has {length} bytes and passes its end"
            )));
        };
        if length < 2 {
            return Err(device_error(format!(
                "a descriptor at byte {offset} of the configuration descriptor has {length} bytes"
            )));
        }
        match (kind, body) {
            (4, [_, _, number, alternate, _, class, subclass, protocol, ..]) => {
                let picoboot = *alternate == 0
                    && (*class, *subclass, *protocol)
                        == (PICOBOOT_CLASS, PICOBOOT_SUBCLASS, PICOBOOT_PROTOCOL);
                // Only the endpoints of the first PICOBOOT interface count.
                current = (picoboot && found.is_none()).then_some(*number);
                found = found.or(current);
            }
            (5, [_, _, address, attributes, ..]) if current.is_some() && attributes & 0x03 == 2 => {
                if address & 0x80 == 0 {
                    out = out.or(Some(*address));
                } else {
                    into = into.or(Some(*address));
                }
            }
            _ => {}
        }
        offset = offset.saturating_add(length);
    }
    match (found, out, into) {
        (Some(number), Some(out), Some(into)) => Ok(PicobootInterface { number, out, into }),
        (None, ..) => Err(device_error(String::from(
            "the device has no PICOBOOT interface (class ff, subclass 00, protocol 00): it is not an RP2350 in BOOTSEL mode, or the OTP of the chip disables the interface",
        ))),
        _ => Err(device_error(String::from(
            "the PICOBOOT interface of the device lacks a bulk OUT or a bulk IN endpoint",
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    /// The configuration descriptor of the boot ROM: a mass storage interface, then PICOBOOT.
    const BOOT_ROM: [u8; 55] = [
        9, 2, 55, 0, 2, 1, 0, 0x80, 0x32, //
        9, 4, 0, 0, 2, 8, 6, 0x50, 0, //
        7, 5, 0x81, 2, 64, 0, 0, //
        7, 5, 0x02, 2, 64, 0, 0, //
        9, 4, 1, 0, 2, 0xff, 0, 0, 0, //
        7, 5, 0x03, 2, 64, 0, 0, //
        7, 5, 0x84, 2, 64, 0, 0, //
    ];

    #[test]
    fn the_interface_of_the_boot_rom_is_found_by_its_class() {
        let interface = find(&BOOT_ROM).unwrap();
        assert_eq!(
            interface,
            PicobootInterface {
                number: 1,
                out: 0x03,
                into: 0x84
            }
        );
    }

    #[test]
    fn a_device_without_the_interface_is_refused() {
        let error = find(&BOOT_ROM[..32]).unwrap_err();
        assert!(error.to_string().contains("no PICOBOOT interface"));
        let mut without_in = BOOT_ROM;
        without_in[50] = 0x04;
        let error = find(&without_in).unwrap_err();
        assert!(error.to_string().contains("bulk OUT or a bulk IN"));
    }

    #[test]
    fn a_descriptor_that_passes_the_end_or_has_no_length_is_refused() {
        let mut long = BOOT_ROM;
        long[48] = 9;
        assert!(
            find(&long)
                .unwrap_err()
                .to_string()
                .contains("passes its end")
        );
        let mut empty = BOOT_ROM;
        empty[9] = 0;
        assert!(
            find(&empty)
                .unwrap_err()
                .to_string()
                .contains("has 0 bytes")
        );
    }
}
