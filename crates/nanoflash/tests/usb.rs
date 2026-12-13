//! Tests of the USB transport traits over a transcript.

use std::time::Duration;

use nanoflash::testing::{UsbTranscript, record_usb, replay_usb};
use nanoflash::transport::{
    ControlRequest, DeviceFilter, InterfaceFilter, Recipient, RequestKind, TransportError,
    UsbDevice, UsbFilter, UsbProvider,
};
use pollster::block_on;

const SESSION: &str = include_str!("transcripts/usb/control-session.txt");
const TIMEOUT: Duration = Duration::from_millis(100);

fn dfu(request: u8, value: u16) -> ControlRequest {
    ControlRequest {
        kind: RequestKind::Class,
        recipient: Recipient::Interface,
        request,
        value,
        index: 0,
    }
}

/// The calls of the transcript `control-session.txt`, on any device and provider.
async fn run_session<P: UsbProvider>(mut device: P::Device, provider: &mut P) {
    let identity = device.identity();
    assert_eq!((identity.vendor, identity.product), (0x0483, 0xdf11));
    let mut descriptor = [0u8; 9];
    let request = ControlRequest {
        kind: RequestKind::Standard,
        recipient: Recipient::Device,
        request: 6,
        value: 0x0200,
        index: 0,
    };
    let count = device.control_in(request, &mut descriptor, TIMEOUT).await;
    assert_eq!(count, Ok(9));
    assert_eq!(descriptor[1], 2);
    device.select_interface(0, 0).await.unwrap();
    let command = [0x21, 0, 0, 0, 8];
    device
        .control_out(dfu(1, 0), &command, TIMEOUT)
        .await
        .unwrap();
    let mut status = [0u8; 6];
    for expected_state in [4, 5] {
        device
            .control_in(dfu(3, 0), &mut status, TIMEOUT)
            .await
            .unwrap();
        assert_eq!(status[4], expected_state);
        device.sleep(Duration::from_millis(100)).await;
    }
    device
        .control_out(dfu(1, 2), &[0xa5; 16], TIMEOUT)
        .await
        .unwrap();
    assert_eq!(
        device.control_out(dfu(4, 0), &[], TIMEOUT).await,
        Err(TransportError::Stall)
    );
    let mut byte = [0u8; 1];
    assert_eq!(
        device.control_in(dfu(5, 0), &mut byte, TIMEOUT).await,
        Err(TransportError::Disconnected)
    );
    device.reset().await.unwrap();
    // The device is the DFU mode of the board: an interface of class 0xfe, subclass 0x01 and
    // protocol 0x02. The runtime interface of the application has the protocol 0x01.
    let filter = UsbFilter::new(DeviceFilter::exact(&identity))
        .with_interface(InterfaceFilter::new(0xfe).with_subclass(1).with_protocol(2));
    let mut device = provider.open(&filter, TIMEOUT).await.unwrap();
    device
        .control_in(dfu(5, 0), &mut byte, TIMEOUT)
        .await
        .unwrap();
    assert_eq!(byte[0], 2);
}

#[test]
fn a_session_uses_every_call_of_the_traits() {
    let (device, mut provider) = replay_usb(UsbTranscript::parse(SESSION).unwrap());
    block_on(run_session(device, &mut provider));
    provider.finish().unwrap();
}

#[test]
fn a_recorded_session_replays_again() {
    let (device, provider) = replay_usb(UsbTranscript::parse(SESSION).unwrap());
    let (device, mut provider) = record_usb(device, provider);
    block_on(run_session(device, &mut provider));
    provider.inner().finish().unwrap();
    // The recording holds the bytes that the host sent where the transcript has a wildcard.
    let text = provider.transcript().to_string();
    assert!(
        text.contains(&format!("0002 0000{}\n", " a5".repeat(16))),
        "{text}"
    );
    let (device, mut replayed) = replay_usb(UsbTranscript::parse(&text).unwrap());
    block_on(run_session(device, &mut replayed));
    replayed.finish().unwrap();
}
