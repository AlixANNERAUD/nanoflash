//! Tests of the USB transport traits over a transcript.

use std::time::Duration;

use nanoflash::testing::{UsbTranscript, replay_usb};
use nanoflash::transport::{
    ControlRequest, DeviceFilter, Recipient, RequestKind, TransportError, UsbDevice, UsbProvider,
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

#[test]
fn a_session_uses_every_call_of_the_traits() {
    let (mut device, mut provider) = replay_usb(UsbTranscript::parse(SESSION).unwrap());
    let identity = device.identity();
    assert_eq!((identity.vendor, identity.product), (0x0483, 0xdf11));
    block_on(async {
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
        assert_eq!(
            device
                .control_in(dfu(5, 0), &mut status[..1], TIMEOUT)
                .await,
            Err(TransportError::Disconnected)
        );
        device.reset().await.unwrap();
        let filter = DeviceFilter::exact(&identity);
        let mut device = provider.open(&filter, TIMEOUT).await.unwrap();
        device
            .control_in(dfu(5, 0), &mut status[..1], TIMEOUT)
            .await
            .unwrap();
        assert_eq!(status[0], 2);
    });
    provider.finish().unwrap();
}
