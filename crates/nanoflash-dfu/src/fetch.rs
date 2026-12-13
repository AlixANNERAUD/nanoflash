//! Reads the descriptors of a device with `GET_DESCRIPTOR`: the configuration descriptor and the
//! strings. A backend reads them itself, so that the same code runs natively and in a browser.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use nanoflash_backend::error::Error;
use nanoflash_layout::transport::{
    ControlRequest, Recipient, RequestKind, TransportError, UsbDevice,
};

use crate::descriptor::{
    DescriptorError, DfuInterface, first_language, parse_configuration, parse_string, total_length,
};
use crate::request::{REQUEST_TIMEOUT, device_error, transport_error};

const GET_DESCRIPTOR: u8 = 6;
const TYPE_CONFIGURATION: u8 = 2;
const TYPE_STRING: u8 = 3;
/// The length of the header of a configuration descriptor.
const HEADER_LENGTH: usize = 9;
/// A string descriptor has at most 255 bytes: its length is one byte.
const STRING_LENGTH: usize = 255;
/// US English, which a device that lists no language is asked for.
const DEFAULT_LANGUAGE: u16 = 0x0409;

fn request(kind: u8, index: u8, language: u16) -> ControlRequest {
    ControlRequest {
        kind: RequestKind::Standard,
        recipient: Recipient::Device,
        request: GET_DESCRIPTOR,
        value: u16::from_be_bytes([kind, index]),
        index: language,
    }
}

fn descriptor_error(error: DescriptorError) -> Error {
    device_error(format!(
        "the device sent a descriptor that is not valid: {error}"
    ))
}

/// A zeroed buffer of `size` bytes. A size that the memory does not hold gives an error.
pub fn buffer(size: usize, what: &str) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(size)
        .map_err(|_| Error::OutOfMemory {
            what: what.into(),
            size: u64::try_from(size).unwrap_or(u64::MAX),
        })?;
    bytes.resize(size, 0);
    Ok(bytes)
}

/// An empty list with room for `count` entries. A count that the memory does not hold gives an
/// error.
pub fn buffer_for<T>(count: usize, what: &str) -> Result<Vec<T>, Error> {
    let mut list = Vec::new();
    list.try_reserve_exact(count)
        .map_err(|_| Error::OutOfMemory {
            what: what.into(),
            size: u64::try_from(count).unwrap_or(u64::MAX),
        })?;
    Ok(list)
}

/// Reads the configuration descriptor and returns its DFU interfaces.
pub async fn read_interfaces<D: UsbDevice>(device: &mut D) -> Result<Vec<DfuInterface>, Error> {
    let during =
        |error: TransportError| transport_error(error, "reading the configuration descriptor");
    let mut header = [0u8; HEADER_LENGTH];
    let length = device
        .control_in(
            request(TYPE_CONFIGURATION, 0, 0),
            &mut header,
            REQUEST_TIMEOUT,
        )
        .await
        .map_err(during)?;
    let total = total_length(header.get(..length).unwrap_or_default()).map_err(descriptor_error)?;
    let mut bytes = buffer(
        usize::from(total).max(HEADER_LENGTH),
        "configuration descriptor",
    )?;
    let length = device
        .control_in(
            request(TYPE_CONFIGURATION, 0, 0),
            &mut bytes,
            REQUEST_TIMEOUT,
        )
        .await
        .map_err(during)?;
    bytes.truncate(length);
    parse_configuration(&bytes).map_err(descriptor_error)
}

/// A string descriptor, or `None` when the device stalls the request.
async fn read_raw<D: UsbDevice>(
    device: &mut D,
    index: u8,
    language: u16,
) -> Result<Option<Vec<u8>>, Error> {
    let mut bytes = [0u8; STRING_LENGTH];
    match device
        .control_in(
            request(TYPE_STRING, index, language),
            &mut bytes,
            REQUEST_TIMEOUT,
        )
        .await
    {
        Ok(length) => Ok(Some(bytes.get(..length).unwrap_or_default().to_vec())),
        Err(TransportError::Stall) => Ok(None),
        Err(error) => Err(transport_error(error, "reading a string descriptor")),
    }
}

/// The language to ask the strings in: the first that the device lists.
pub async fn read_language<D: UsbDevice>(device: &mut D) -> Result<u16, Error> {
    let Some(bytes) = read_raw(device, 0, 0).await? else {
        return Ok(DEFAULT_LANGUAGE);
    };
    Ok(first_language(&bytes)
        .map_err(descriptor_error)?
        .unwrap_or(DEFAULT_LANGUAGE))
}

/// The string `index`, or `None` when the index is 0 or the device stalls the request.
pub async fn read_name<D: UsbDevice>(
    device: &mut D,
    language: u16,
    index: u8,
) -> Result<Option<String>, Error> {
    if index == 0 {
        return Ok(None);
    }
    match read_raw(device, index, language).await? {
        Some(bytes) => parse_string(&bytes).map(Some).map_err(descriptor_error),
        None => Ok(None),
    }
}
