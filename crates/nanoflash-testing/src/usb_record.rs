//! USB devices that record what passes through them into a transcript.
//!
//! A call that fails with an error that a transcript cannot tell is not recorded. A transfer that
//! fails with `Io` is recorded as `! timeout`, because the trait gives a timeout that error.

use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;

use super::transcript::{HostToken, OpenFailure};
use super::usb_transcript::{UsbEntry, UsbEvent, UsbTranscript};
use nanoflash_layout::transport::{
    ControlRequest, Duration, TransportError, UsbDevice, UsbFilter, UsbIdentity, UsbProvider,
    check_bulk_length, check_control_length,
};

struct Recording {
    identity: UsbIdentity,
    events: Vec<UsbEvent>,
}

impl Recording {
    /// Records the events of a call that ended with `result`: the call, then its failure, or the
    /// event that `success` gives for the value of a success.
    fn call<T>(
        &mut self,
        event: UsbEvent,
        result: &Result<T, TransportError>,
        success: impl FnOnce(&T) -> Option<UsbEvent>,
    ) {
        let failure = match result {
            Ok(value) => {
                self.events.push(event);
                self.events.extend(success(value));
                return;
            }
            Err(TransportError::Stall) => UsbEvent::Stall,
            Err(TransportError::Io { .. }) => UsbEvent::Timeout,
            Err(TransportError::Disconnected) => UsbEvent::Disconnect,
            Err(_) => return,
        };
        self.events.push(event);
        self.events.push(failure);
    }
}

/// A device that records every call into the transcript it shares with its provider.
pub struct UsbRecordingDevice<D> {
    inner: D,
    recording: Rc<RefCell<Recording>>,
}

/// A provider that records its opens, and wraps the devices it opens in recording devices.
pub struct UsbRecordingProvider<P> {
    inner: P,
    recording: Rc<RefCell<Recording>>,
}

/// Records the session of `device` and of the devices `provider` opens.
pub fn record_usb<P: UsbProvider>(
    device: P::Device,
    provider: P,
) -> (UsbRecordingDevice<P::Device>, UsbRecordingProvider<P>) {
    let recording = Rc::new(RefCell::new(Recording {
        identity: device.identity(),
        events: Vec::new(),
    }));
    (
        UsbRecordingDevice {
            inner: device,
            recording: Rc::clone(&recording),
        },
        UsbRecordingProvider {
            inner: provider,
            recording,
        },
    )
}

impl<P: UsbProvider> UsbRecordingProvider<P> {
    /// The session recorded so far.
    pub fn transcript(&self) -> UsbTranscript {
        let recording = self.recording.borrow();
        UsbTranscript {
            identity: recording.identity.clone(),
            events: recording
                .events
                .iter()
                .enumerate()
                .map(|(index, event)| UsbEntry {
                    // The first line of the text is the identity.
                    line: index + 2,
                    event: event.clone(),
                })
                .collect(),
        }
    }

    /// The provider being recorded.
    pub fn inner(&self) -> &P {
        &self.inner
    }
}

impl<D: UsbDevice> UsbDevice for UsbRecordingDevice<D> {
    async fn control_in(
        &mut self,
        request: ControlRequest,
        buffer: &mut [u8],
        timeout: Duration,
    ) -> Result<usize, TransportError> {
        // A transcript cannot hold a longer request, and a device refuses it: so does the
        // recorder, before the device sees it, and it records nothing.
        check_control_length(buffer.len())?;
        let length = buffer.len();
        let result = self.inner.control_in(request, buffer, timeout).await;
        self.recording
            .borrow_mut()
            .call(UsbEvent::In { request, length }, &result, |count| {
                let received = buffer.get(..*count).unwrap_or(&[]);
                Some(UsbEvent::Answer(received.to_vec()))
            });
        result
    }

    async fn control_out(
        &mut self,
        request: ControlRequest,
        data: &[u8],
        timeout: Duration,
    ) -> Result<(), TransportError> {
        check_control_length(data.len())?;
        let result = self.inner.control_out(request, data, timeout).await;
        let data = data.iter().map(|byte| HostToken::Byte(*byte)).collect();
        self.recording
            .borrow_mut()
            .call(UsbEvent::Out { request, data }, &result, |_| None);
        result
    }

    async fn select_interface(
        &mut self,
        interface: u8,
        alternate: u8,
    ) -> Result<(), TransportError> {
        let result = self.inner.select_interface(interface, alternate).await;
        let event = UsbEvent::Select {
            interface,
            alternate,
        };
        self.recording.borrow_mut().call(event, &result, |_| None);
        result
    }

    async fn reset(&mut self) -> Result<(), TransportError> {
        let result = self.inner.reset().await;
        self.recording
            .borrow_mut()
            .call(UsbEvent::Reset, &result, |_| None);
        result
    }

    async fn bulk_out(
        &mut self,
        endpoint: u8,
        data: &[u8],
        timeout: Duration,
    ) -> Result<(), TransportError> {
        check_bulk_length(data.len())?;
        let result = self.inner.bulk_out(endpoint, data, timeout).await;
        let data = data.iter().map(|byte| HostToken::Byte(*byte)).collect();
        self.recording
            .borrow_mut()
            .call(UsbEvent::BulkOut { endpoint, data }, &result, |_| None);
        result
    }

    async fn bulk_in(
        &mut self,
        endpoint: u8,
        buffer: &mut [u8],
        timeout: Duration,
    ) -> Result<usize, TransportError> {
        check_bulk_length(buffer.len())?;
        let length = buffer.len();
        let result = self.inner.bulk_in(endpoint, buffer, timeout).await;
        self.recording
            .borrow_mut()
            .call(UsbEvent::BulkIn { endpoint, length }, &result, |count| {
                let received = buffer.get(..*count).unwrap_or(&[]);
                Some(UsbEvent::Answer(received.to_vec()))
            });
        result
    }

    async fn clear_halt(&mut self, endpoint: u8) -> Result<(), TransportError> {
        let result = self.inner.clear_halt(endpoint).await;
        self.recording
            .borrow_mut()
            .call(UsbEvent::ClearHalt { endpoint }, &result, |_| None);
        result
    }

    fn has_pending_transfer(&self) -> bool {
        self.inner.has_pending_transfer()
    }

    async fn sleep(&mut self, duration: Duration) {
        self.inner.sleep(duration).await;
        self.recording
            .borrow_mut()
            .events
            .push(UsbEvent::Sleep(duration));
    }

    fn identity(&self) -> UsbIdentity {
        self.inner.identity()
    }
}

impl<P: UsbProvider> UsbProvider for UsbRecordingProvider<P> {
    type Device = UsbRecordingDevice<P::Device>;

    async fn open(
        &mut self,
        filter: &UsbFilter,
        timeout: Duration,
    ) -> Result<Self::Device, TransportError> {
        let device = match self.inner.open(filter, timeout).await {
            Ok(device) => device,
            Err(error) => {
                let failure = match error {
                    TransportError::NotFound { .. } => Some(OpenFailure::NotFound),
                    TransportError::NotGranted { .. } => Some(OpenFailure::NotGranted),
                    _ => None,
                };
                if let Some(failure) = failure {
                    self.recording
                        .borrow_mut()
                        .events
                        .push(UsbEvent::OpenFails(failure));
                }
                return Err(error);
            }
        };
        self.recording.borrow_mut().events.push(UsbEvent::Reopen {
            identity: device.identity(),
            // A device that the provider opened has the interface of the filter. The recording
            // writes only the parts that the filter has: it does not know the others. With a
            // protocol and no subclass, the subclass is not known either, but the line must write
            // one: it writes 00, and the event has 00 too, so that it equals the text read back.
            interfaces: filter
                .interface
                .map(|mut interface| {
                    if interface.protocol.is_some() && interface.subclass.is_none() {
                        interface.subclass = Some(0);
                    }
                    interface
                })
                .into_iter()
                .collect(),
        });
        Ok(UsbRecordingDevice {
            inner: device,
            recording: Rc::clone(&self.recording),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replay_usb;
    use alloc::string::ToString;
    use nanoflash_layout::transport::{DeviceFilter, InterfaceFilter, Recipient, RequestKind};
    use pollster::block_on;

    const TIMEOUT: Duration = Duration::from_millis(10);

    const fn request(request: u8) -> ControlRequest {
        ControlRequest {
            kind: RequestKind::Class,
            recipient: Recipient::Interface,
            request,
            value: 0,
            index: 0,
        }
    }

    #[test]
    fn recording_a_replay_gives_the_same_transcript() {
        let transcript = UsbTranscript::parse(
            "! identity 0483:df11 abc\n\
             > in class interface 03 0000 0000 len 6\n\
             < 00 64 00 00 04 00\n\
             > select 0 1\n\
             > out class interface 01 0000 0000 21 00 08\n\
             > out class interface 01 0000 0000\n\
             ! stall\n\
             > in class interface 05 0000 0000 len 1\n\
             ! timeout\n\
             ! sleep 100\n\
             > in class interface 05 0000 0000 len 1\n\
             <\n\
             > select 1 0\n\
             ! disconnect\n\
             > reset\n\
             ! reopen 0483:df11 abc class=fe/01\n\
             > in class interface 05 0000 0000 len 1\n\
             < 02\n\
             > bulk-out 03 0b d1\n\
             > bulk-in 84 len 4\n\
             < 01 02\n\
             > bulk-out 03\n\
             ! stall\n\
             > clear-halt 03\n\
             ! open-fails not-found\n\
             ! open-fails not-granted\n",
        )
        .unwrap();
        let (device, provider) = replay_usb(transcript.clone());
        let (mut device, mut provider) = record_usb(device, provider);
        // The recording writes the interface of the filter into the reopen line.
        let filter = UsbFilter::new(DeviceFilter {
            vendor: 0x0483,
            product: None,
            serial_number: None,
        })
        .with_interface(InterfaceFilter::new(0xfe).with_subclass(1));
        block_on(async {
            let mut buffer = [0u8; 6];
            assert_eq!(
                device.control_in(request(3), &mut buffer, TIMEOUT).await,
                Ok(6)
            );
            device.select_interface(0, 1).await.unwrap();
            device
                .control_out(request(1), &[0x21, 0, 8], TIMEOUT)
                .await
                .unwrap();
            assert_eq!(
                device.control_out(request(1), &[], TIMEOUT).await,
                Err(TransportError::Stall)
            );
            assert!(matches!(
                device
                    .control_in(request(5), &mut buffer[..1], TIMEOUT)
                    .await,
                Err(TransportError::Io { .. })
            ));
            device.sleep(Duration::from_millis(100)).await;
            assert_eq!(
                device
                    .control_in(request(5), &mut buffer[..1], TIMEOUT)
                    .await,
                Ok(0)
            );
            assert_eq!(
                device.select_interface(1, 0).await,
                Err(TransportError::Disconnected)
            );
            device.reset().await.unwrap();
            let mut reopened = provider.open(&filter, TIMEOUT).await.unwrap();
            assert_eq!(
                reopened
                    .control_in(request(5), &mut buffer[..1], TIMEOUT)
                    .await,
                Ok(1)
            );
            reopened.bulk_out(3, &[0x0b, 0xd1], TIMEOUT).await.unwrap();
            let mut bulk = [0u8; 4];
            assert_eq!(reopened.bulk_in(0x84, &mut bulk, TIMEOUT).await, Ok(2));
            assert_eq!(
                reopened.bulk_out(3, &[], TIMEOUT).await,
                Err(TransportError::Stall)
            );
            reopened.clear_halt(3).await.unwrap();
            assert!(matches!(
                provider.open(&filter, TIMEOUT).await,
                Err(TransportError::NotFound { .. })
            ));
            assert!(matches!(
                provider.open(&filter, TIMEOUT).await,
                Err(TransportError::NotGranted { .. })
            ));
        });
        let recorded = provider.transcript();
        assert_eq!(recorded.identity, transcript.identity);
        let events = |transcript: &UsbTranscript| -> Vec<UsbEvent> {
            transcript
                .events
                .iter()
                .map(|entry| entry.event.clone())
                .collect()
        };
        assert_eq!(events(&recorded), events(&transcript));
        // The text of the recording reads back and has the line numbers of the text.
        let text = alloc::string::ToString::to_string(&recorded);
        let again = UsbTranscript::parse(&text).unwrap();
        assert_eq!(again, recorded);
        provider.inner().finish().unwrap();
    }

    #[test]
    fn a_reopen_line_has_only_the_parts_of_the_filter() {
        let vendor = || {
            UsbFilter::new(DeviceFilter {
                vendor: 0x0483,
                product: None,
                serial_number: None,
            })
        };
        let cases = [
            (vendor(), ""),
            (
                vendor().with_interface(InterfaceFilter::new(0xfe)),
                " class=fe",
            ),
            (
                vendor().with_interface(InterfaceFilter::new(0xfe).with_subclass(1)),
                " class=fe/01",
            ),
            (
                vendor()
                    .with_interface(InterfaceFilter::new(0xfe).with_subclass(1).with_protocol(2)),
                " class=fe/01/02",
            ),
            // A protocol without a subclass: the subclass is written as 00, which a replay counts
            // for a missing subclass anyway.
            (
                vendor().with_interface(InterfaceFilter::new(0xfe).with_protocol(2)),
                " class=fe/00/02",
            ),
        ];
        for (filter, written) in cases {
            let text = alloc::format!("! identity 0483:df11\n! reopen 0483:df11{written}\n");
            let (device, provider) = replay_usb(UsbTranscript::parse(&text).unwrap());
            let (_, mut provider) = record_usb(device, provider);
            block_on(provider.open(&filter, TIMEOUT)).unwrap();
            let recorded = provider.transcript().to_string();
            assert!(
                recorded.ends_with(&alloc::format!("! reopen 0483:df11{written}\n")),
                "{recorded}"
            );
            // The recording reads back to the same events, and the same filter opens the device
            // again.
            let parsed = UsbTranscript::parse(&recorded).unwrap();
            assert_eq!(parsed, provider.transcript(), "{recorded}");
            let (_, mut again) = replay_usb(parsed);
            block_on(again.open(&filter, TIMEOUT)).unwrap();
            again.finish().unwrap();
        }
    }

    #[test]
    fn a_request_above_65535_bytes_is_refused_and_not_recorded() {
        let (device, provider) =
            replay_usb(UsbTranscript::parse("! identity 0483:df11\n> reset\n").unwrap());
        let (mut device, provider) = record_usb(device, provider);
        let refusal = TransportError::Io {
            message: "a control transfer holds at most 65535 bytes, not 70000".into(),
        };
        let mut buffer = alloc::vec![0u8; 70_000];
        assert_eq!(
            block_on(device.control_in(request(3), &mut buffer, TIMEOUT)),
            Err(refusal.clone())
        );
        assert_eq!(
            block_on(device.control_out(request(1), &buffer, TIMEOUT)),
            Err(refusal)
        );
        // The device did not see the calls: its transcript still starts with the reset.
        assert!(provider.transcript().events.is_empty());
        block_on(device.reset()).unwrap();
        provider.inner().finish().unwrap();
        // The largest request is allowed.
        let mut largest = alloc::vec![0u8; 65_535];
        assert!(matches!(
            block_on(device.control_in(request(3), &mut largest, TIMEOUT)),
            Err(TransportError::Replay { .. })
        ));
    }

    #[test]
    fn an_error_that_a_transcript_cannot_tell_is_not_recorded() {
        let (device, provider) =
            replay_usb(UsbTranscript::parse("! identity 0483:df11\n> reset\n").unwrap());
        let (mut device, provider) = record_usb(device, provider);
        // The replay reports a divergence for this call: the recording drops the call.
        assert!(matches!(
            block_on(device.select_interface(0, 0)),
            Err(TransportError::Replay { .. })
        ));
        assert!(provider.transcript().events.is_empty());
        block_on(device.reset()).unwrap();
        assert_eq!(provider.transcript().events.len(), 1);
    }
}
