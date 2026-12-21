//! A USB device that follows a transcript and reports where the host diverges from it.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

use super::replay::step;
use super::transcript::{HostToken, OpenFailure};
use super::usb_transcript::{UsbEntry, UsbEvent, UsbTranscript};
use nanoflash_layout::transport::{
    ControlRequest, Duration, InterfaceFilter, TransportError, UsbDevice, UsbFilter, UsbIdentity,
    UsbInterface, UsbProvider, check_bulk_length, check_control_length,
};

/// How many bytes of a write that does not match the message of a divergence shows.
const MAXIMUM_SHOWN: usize = 64;

struct State {
    events: Vec<UsbEntry>,
    /// The index of the next event.
    next: usize,
}

/// Compares the bytes that the host sends with the tokens of a line.
fn match_tokens(tokens: &[HostToken], data: &[u8]) -> Result<(), String> {
    let (mut position, mut count) = (0, 0);
    for &byte in data {
        (position, count) = step(tokens, position, count, byte)?;
    }
    if position < tokens.len() {
        return Err(format!(
            "the host sent {} bytes, fewer than the transcript has",
            data.len()
        ));
    }
    Ok(())
}

impl State {
    fn event(&self) -> Option<&UsbEvent> {
        self.events.get(self.next).map(|entry| &entry.event)
    }

    fn line(&self) -> usize {
        self.events
            .get(self.next)
            .or(self.events.last())
            .map_or(0, |entry| entry.line)
    }

    fn unexpected(&self, got: &str) -> TransportError {
        match self.events.get(self.next) {
            Some(entry) => TransportError::Replay {
                line: entry.line,
                message: format!("expected {}, got {got}", entry.event),
            },
            None => TransportError::Replay {
                line: self.line(),
                message: format!("expected the end of the transcript, got {got}"),
            },
        }
    }

    /// The failure that the event at the cursor tells, which it consumes.
    fn failure(&mut self) -> Option<TransportError> {
        let error = match self.event()? {
            UsbEvent::Stall => TransportError::Stall,
            UsbEvent::Timeout => TransportError::Io {
                message: "timed out".to_string(),
            },
            UsbEvent::Disconnect => TransportError::Disconnected,
            _ => return None,
        };
        self.next += 1;
        Some(error)
    }

    /// Consumes the event at the cursor when it is `expected`, then the failure after it, if any.
    fn call(&mut self, expected: &UsbEvent) -> Result<(), TransportError> {
        if self.event() != Some(expected) {
            return Err(self.unexpected(&expected.to_string()));
        }
        self.next += 1;
        self.failure().map_or(Ok(()), Err)
    }

    fn control_in(
        &mut self,
        request: ControlRequest,
        buffer: &mut [u8],
    ) -> Result<usize, TransportError> {
        // The same refusal as the native device and the recorder, before the transcript is read.
        check_control_length(buffer.len())?;
        let expected = UsbEvent::In {
            request,
            length: buffer.len(),
        };
        self.read(&expected, buffer)
    }

    fn bulk_in(&mut self, endpoint: u8, buffer: &mut [u8]) -> Result<usize, TransportError> {
        check_bulk_length(buffer.len())?;
        let expected = UsbEvent::BulkIn {
            endpoint,
            length: buffer.len(),
        };
        self.read(&expected, buffer)
    }

    /// Consumes `expected`, then its failure or the answer, which fills `buffer`.
    fn read(&mut self, expected: &UsbEvent, buffer: &mut [u8]) -> Result<usize, TransportError> {
        if self.event() != Some(expected) {
            return Err(self.unexpected(&expected.to_string()));
        }
        let request_line = self.line();
        self.next += 1;
        if let Some(error) = self.failure() {
            return Err(error);
        }
        let Some(UsbEvent::Answer(bytes)) = self.event() else {
            return Err(TransportError::Replay {
                line: request_line,
                message: "the transcript has no answer for this request".to_string(),
            });
        };
        let line = self.line();
        let Some(destination) = buffer.get_mut(..bytes.len()) else {
            return Err(TransportError::Replay {
                line,
                message: format!(
                    "the answer has {} bytes, the request has room for {}",
                    bytes.len(),
                    buffer.len()
                ),
            });
        };
        destination.copy_from_slice(bytes);
        let count = bytes.len();
        self.next += 1;
        Ok(count)
    }

    fn control_out(&mut self, request: ControlRequest, data: &[u8]) -> Result<(), TransportError> {
        check_control_length(data.len())?;
        let tokens = match self.event() {
            Some(UsbEvent::Out {
                request: expected,
                data: tokens,
            }) if *expected == request => Some(tokens.clone()),
            _ => None,
        };
        self.write(tokens, data, |data| UsbEvent::Out { request, data })
    }

    fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> Result<(), TransportError> {
        check_bulk_length(data.len())?;
        let tokens = match self.event() {
            Some(UsbEvent::BulkOut {
                endpoint: expected,
                data: tokens,
            }) if *expected == endpoint => Some(tokens.clone()),
            _ => None,
        };
        self.write(tokens, data, |data| UsbEvent::BulkOut { endpoint, data })
    }

    /// Compares `data` with the `tokens` of the event at the cursor, `None` when the event is not
    /// the write that the host does. `event` makes the event of the write, for a message.
    fn write(
        &mut self,
        tokens: Option<Vec<HostToken>>,
        data: &[u8],
        event: impl FnOnce(Vec<HostToken>) -> UsbEvent,
    ) -> Result<(), TransportError> {
        let line = self.line();
        match tokens {
            Some(tokens) => {
                match_tokens(&tokens, data)
                    .map_err(|message| TransportError::Replay { line, message })?;
            }
            None => {
                // A long write is not printed whole: the first bytes and the length tell enough.
                let shown = data.len().min(MAXIMUM_SHOWN);
                let got = event(
                    data.iter()
                        .take(shown)
                        .map(|byte| HostToken::Byte(*byte))
                        .collect(),
                );
                let more = if shown < data.len() {
                    format!(
                        " and {} more bytes ({} in all)",
                        data.len() - shown,
                        data.len()
                    )
                } else {
                    String::new()
                };
                return Err(self.unexpected(&format!("{got}{more}")));
            }
        }
        self.next += 1;
        self.failure().map_or(Ok(()), Err)
    }
}

/// The device of a replayed USB session.
pub struct UsbReplayDevice {
    state: Rc<RefCell<State>>,
    identity: UsbIdentity,
}

/// The provider of a replayed USB session.
pub struct UsbReplayProvider {
    state: Rc<RefCell<State>>,
}

/// Replays `transcript`: the device starts with its identity, the provider opens the devices of
/// its `! reopen` events, and both consume the same events in order.
pub fn replay_usb(transcript: UsbTranscript) -> (UsbReplayDevice, UsbReplayProvider) {
    let state = Rc::new(RefCell::new(State {
        events: transcript.events,
        next: 0,
    }));
    (
        UsbReplayDevice {
            state: Rc::clone(&state),
            identity: transcript.identity,
        },
        UsbReplayProvider { state },
    )
}

impl UsbReplayProvider {
    /// Fails, naming the line of the first event that was never reached.
    pub fn finish(&self) -> Result<(), TransportError> {
        let state = self.state.borrow();
        match state.events.get(state.next) {
            None => Ok(()),
            Some(entry) => Err(TransportError::Replay {
                line: entry.line,
                message: format!("the session ended before {}", entry.event),
            }),
        }
    }
}

impl UsbDevice for UsbReplayDevice {
    async fn control_in(
        &mut self,
        request: ControlRequest,
        buffer: &mut [u8],
        _timeout: Duration,
    ) -> Result<usize, TransportError> {
        self.state.borrow_mut().control_in(request, buffer)
    }

    async fn control_out(
        &mut self,
        request: ControlRequest,
        data: &[u8],
        _timeout: Duration,
    ) -> Result<(), TransportError> {
        self.state.borrow_mut().control_out(request, data)
    }

    async fn select_interface(
        &mut self,
        interface: u8,
        alternate: u8,
    ) -> Result<(), TransportError> {
        self.state.borrow_mut().call(&UsbEvent::Select {
            interface,
            alternate,
        })
    }

    async fn reset(&mut self) -> Result<(), TransportError> {
        self.state.borrow_mut().call(&UsbEvent::Reset)
    }

    async fn bulk_out(
        &mut self,
        endpoint: u8,
        data: &[u8],
        _timeout: Duration,
    ) -> Result<(), TransportError> {
        self.state.borrow_mut().bulk_out(endpoint, data)
    }

    async fn bulk_in(
        &mut self,
        endpoint: u8,
        buffer: &mut [u8],
        _timeout: Duration,
    ) -> Result<usize, TransportError> {
        self.state.borrow_mut().bulk_in(endpoint, buffer)
    }

    async fn clear_halt(&mut self, endpoint: u8) -> Result<(), TransportError> {
        self.state
            .borrow_mut()
            .call(&UsbEvent::ClearHalt { endpoint })
    }

    async fn sleep(&mut self, duration: Duration) {
        // The trait gives a sleep no way to fail; a divergence surfaces at the next fallible
        // call or at `finish`, because the event is left unconsumed.
        let mut state = self.state.borrow_mut();
        // The text of a transcript has whole milliseconds, so the comparison has them too: a
        // recorded sleep of 1.5 ms is written `! sleep 1`.
        let matches = match state.event() {
            Some(UsbEvent::Sleep(expected)) => expected.as_millis() == duration.as_millis(),
            _ => false,
        };
        if matches {
            state.next += 1;
        }
    }

    fn identity(&self) -> UsbIdentity {
        self.identity.clone()
    }
}

/// The interfaces that a `! reopen` line gives. A part that the line does not write counts as 0.
fn device_interfaces(written: &[InterfaceFilter]) -> Vec<UsbInterface> {
    written
        .iter()
        .map(|interface| {
            UsbInterface::new(
                interface.class,
                interface.subclass.unwrap_or(0),
                interface.protocol.unwrap_or(0),
            )
        })
        .collect()
}

impl UsbProvider for UsbReplayProvider {
    type Device = UsbReplayDevice;

    async fn open(
        &mut self,
        filter: &UsbFilter,
        _timeout: Duration,
    ) -> Result<UsbReplayDevice, TransportError> {
        let mut state = self.state.borrow_mut();
        if let Some(UsbEvent::OpenFails(failure)) = state.event() {
            let filter = filter.to_string();
            let error = match failure {
                OpenFailure::NotFound => TransportError::NotFound { filter },
                OpenFailure::NotGranted => TransportError::NotGranted { filter },
            };
            state.next += 1;
            return Err(error);
        }
        // The device of the transcript must be one that the filter selects.
        let identity = match state.event() {
            Some(UsbEvent::Reopen {
                identity,
                interfaces,
            }) if filter.matches(identity, &device_interfaces(interfaces)) => identity.clone(),
            _ => return Err(state.unexpected(&format!("an open of {filter}"))),
        };
        state.next += 1;
        drop(state);
        Ok(UsbReplayDevice {
            state: Rc::clone(&self.state),
            identity,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanoflash_layout::transport::{DeviceFilter, Recipient, RequestKind};
    use pollster::block_on;

    const TIMEOUT: Duration = Duration::from_millis(100);

    const GET_DESCRIPTOR: ControlRequest = ControlRequest {
        kind: RequestKind::Standard,
        recipient: Recipient::Device,
        request: 6,
        value: 0x0200,
        index: 0,
    };

    const fn dfu(request: u8, value: u16) -> ControlRequest {
        ControlRequest {
            kind: RequestKind::Class,
            recipient: Recipient::Interface,
            request,
            value,
            index: 0,
        }
    }

    fn device(text: &str) -> (UsbReplayDevice, UsbReplayProvider) {
        replay_usb(UsbTranscript::parse(&format!("! identity 0483:df11 abc\n{text}")).unwrap())
    }

    #[test]
    fn replay_follows_the_transcript() {
        let (mut device, provider) = device(
            "> in standard device 06 0200 0000 len 8\n< 09 02 36\n\
             > select 0 1\n\
             > out class interface 01 0000 0000 21 .. 08\n\
             > in class interface 03 0000 0000 len 6\n< 00 64 00 00 04 00\n\
             ! sleep 100\n\
             > out class interface 01 0002 0000 ..4\n\
             > reset\n",
        );
        assert_eq!(device.identity().serial_number.as_deref(), Some("abc"));
        block_on(async {
            let mut buffer = [0u8; 8];
            let count = device
                .control_in(GET_DESCRIPTOR, &mut buffer, TIMEOUT)
                .await
                .unwrap();
            assert_eq!((count, &buffer[..3]), (3, &[9, 2, 0x36][..]));
            device.select_interface(0, 1).await.unwrap();
            device
                .control_out(dfu(1, 0), &[0x21, 1, 2, 3, 8], TIMEOUT)
                .await
                .unwrap();
            let mut status = [0u8; 6];
            assert_eq!(
                device.control_in(dfu(3, 0), &mut status, TIMEOUT).await,
                Ok(6)
            );
            assert_eq!(status, [0, 0x64, 0, 0, 4, 0]);
            device.sleep(Duration::from_millis(100)).await;
            device
                .control_out(dfu(1, 2), &[9, 9, 9, 9], TIMEOUT)
                .await
                .unwrap();
            device.reset().await.unwrap();
        });
        provider.finish().unwrap();
    }

    #[test]
    fn replay_follows_the_bulk_transfers() {
        let (mut first, provider) = device(
            "> bulk-out 03 0b d1 ..2\n\
             > bulk-in 84 len 64\n< 01 02 03\n\
             > bulk-in 84 len 64\n<\n\
             > bulk-out 03\n! stall\n\
             > clear-halt 03\n\
             > bulk-in 84 len 2\n< 01 02 03\n",
        );
        block_on(async {
            first
                .bulk_out(3, &[0x0b, 0xd1, 7, 8], TIMEOUT)
                .await
                .unwrap();
            let mut buffer = [0u8; 64];
            assert_eq!(first.bulk_in(0x84, &mut buffer, TIMEOUT).await, Ok(3));
            assert_eq!(&buffer[..3], &[1, 2, 3]);
            assert_eq!(first.bulk_in(0x84, &mut buffer, TIMEOUT).await, Ok(0));
            assert_eq!(
                first.bulk_out(3, &[], TIMEOUT).await,
                Err(TransportError::Stall)
            );
            first.clear_halt(3).await.unwrap();
            // An answer longer than the buffer is a divergence.
            let mut short = [0u8; 2];
            assert!(matches!(
                first.bulk_in(0x84, &mut short, TIMEOUT).await,
                Err(TransportError::Replay { line: 11, .. })
            ));
        });
        // The answer that did not fit is not consumed.
        assert!(provider.finish().is_err());
        // Another endpoint, other bytes or another length diverge.
        let (mut other, _) = device("> bulk-out 03 0b\n> bulk-in 84 len 64\n");
        block_on(async {
            assert!(matches!(
                other.bulk_out(2, &[0x0b], TIMEOUT).await,
                Err(TransportError::Replay { line: 2, .. })
            ));
            assert!(matches!(
                other.bulk_out(3, &[0x0c], TIMEOUT).await,
                Err(TransportError::Replay { line: 2, .. })
            ));
            other.bulk_out(3, &[0x0b], TIMEOUT).await.unwrap();
            let mut buffer = [0u8; 32];
            match other.bulk_in(0x84, &mut buffer, TIMEOUT).await {
                Err(TransportError::Replay { line: 3, message }) => {
                    assert!(message.contains("> bulk-in 84 len 32"), "{message}");
                }
                other => panic!("{other:?}"),
            }
        });
        // A transfer longer than a transcript holds is refused before the transcript is read.
        let (mut long_reader, _) = device("> bulk-in 84 len 1\n< 01\n");
        let mut long = alloc::vec![0u8; 65537];
        assert!(matches!(
            block_on(long_reader.bulk_in(0x84, &mut long, TIMEOUT)),
            Err(TransportError::Io { .. })
        ));
    }

    #[test]
    fn a_failure_line_fails_the_call_before_it() {
        let (mut device, provider) = device(
            "> in class interface 03 0000 0000 len 6\n! stall\n\
             > out class interface 01 0000 0000\n! timeout\n\
             > select 0 0\n! disconnect\n\
             > reset\n\
             > in class interface 03 0000 0000 len 6\n< \n",
        );
        block_on(async {
            let mut status = [0u8; 6];
            assert_eq!(
                device.control_in(dfu(3, 0), &mut status, TIMEOUT).await,
                Err(TransportError::Stall)
            );
            assert_eq!(
                device.control_out(dfu(1, 0), &[], TIMEOUT).await,
                Err(TransportError::Io {
                    message: "timed out".into()
                })
            );
            assert_eq!(
                device.select_interface(0, 0).await,
                Err(TransportError::Disconnected)
            );
            device.reset().await.unwrap();
            // A zero-length answer is an answer.
            assert_eq!(
                device.control_in(dfu(3, 0), &mut status, TIMEOUT).await,
                Ok(0)
            );
        });
        provider.finish().unwrap();
    }

    #[test]
    fn replay_reports_divergence() {
        let line_of = |error: TransportError| match error {
            TransportError::Replay { line, message } => (line, message),
            other => panic!("{other:?}"),
        };
        // A different request.
        let (mut device, _) = device("> in standard device 06 0200 0000 len 8\n< 00\n");
        let mut buffer = [0u8; 8];
        let (line, message) =
            line_of(block_on(device.control_in(dfu(3, 0), &mut buffer, TIMEOUT)).unwrap_err());
        assert_eq!(line, 2);
        assert!(
            message.contains("expected > in standard device"),
            "{message}"
        );
        // A different buffer length.
        let mut short = [0u8; 4];
        let (_, message) =
            line_of(block_on(device.control_in(GET_DESCRIPTOR, &mut short, TIMEOUT)).unwrap_err());
        assert!(message.contains("len 4"), "{message}");
        // Different data.
        let (mut device, _) = self::device("> out class interface 01 0000 0000 21 00\n");
        let (line, message) =
            line_of(block_on(device.control_out(dfu(1, 0), &[0x21, 1], TIMEOUT)).unwrap_err());
        assert_eq!(line, 2);
        assert!(message.contains("expected 00, got 01"), "{message}");
        let (_, message) =
            line_of(block_on(device.control_out(dfu(1, 0), &[0x21], TIMEOUT)).unwrap_err());
        assert!(message.contains("fewer than the transcript"), "{message}");
        // An answer that does not fit, and a request without an answer.
        let (mut device, _) = self::device("> in class interface 03 0000 0000 len 2\n< 01 02 03\n");
        let (line, message) =
            line_of(block_on(device.control_in(dfu(3, 0), &mut short[..2], TIMEOUT)).unwrap_err());
        assert_eq!(line, 3);
        assert!(message.contains("room for 2"), "{message}");
        let (mut device, _) = self::device("> in class interface 03 0000 0000 len 2\n> reset\n");
        let (line, message) =
            line_of(block_on(device.control_in(dfu(3, 0), &mut short[..2], TIMEOUT)).unwrap_err());
        assert_eq!(line, 2);
        assert!(message.contains("no answer"), "{message}");
        // The end of the transcript, and a step that was never reached.
        let (mut device, provider) = self::device("> reset\n! sleep 5\n");
        block_on(device.reset()).unwrap();
        let (_, message) = line_of(block_on(device.reset()).unwrap_err());
        assert!(
            message.contains("expected ! sleep 5, got > reset"),
            "{message}"
        );
        assert!(provider.finish().is_err());
        let (mut device, _) = self::device("");
        let (_, message) = line_of(block_on(device.select_interface(1, 2)).unwrap_err());
        assert!(message.contains("end of the transcript"), "{message}");
    }

    #[test]
    fn a_reopen_needs_the_interface_of_the_filter() {
        let vendor = || {
            UsbFilter::new(DeviceFilter {
                vendor: 0x0483,
                product: None,
                serial_number: None,
            })
        };
        let with_subclass = vendor().with_interface(InterfaceFilter::new(0xfe).with_subclass(1));
        let (_, mut provider) = self::device("! reopen 0483:374b class=03/00 class=fe/01\n");
        // The device has the interface, so the filter selects it.
        block_on(provider.open(&with_subclass, TIMEOUT)).unwrap();
        provider.finish().unwrap();
        // A device without the interface, or with another subclass, is a divergence.
        for text in [
            "! reopen 0483:374b class=03/00\n",
            "! reopen 0483:374b class=fe/02\n",
        ] {
            let (_, mut provider) = self::device(text);
            match block_on(provider.open(&with_subclass, TIMEOUT)) {
                Err(TransportError::Replay { line: 2, message }) => {
                    assert!(
                        message.contains("with an interface of class 0xfe"),
                        "{message}"
                    );
                }
                other => panic!("{:?}", other.err()),
            }
        }
        let any_subclass = vendor().with_interface(InterfaceFilter::new(0xfe));
        let (_, mut provider) = self::device("! reopen 0483:374b class=fe/02\n");
        assert!(block_on(provider.open(&any_subclass, TIMEOUT)).is_ok());
    }

    #[test]
    fn the_protocol_tells_the_runtime_interface_from_the_dfu_mode() {
        let dfu_mode = UsbFilter::new(DeviceFilter {
            vendor: 0x0483,
            product: Some(0xdf11),
            serial_number: None,
        })
        .with_interface(InterfaceFilter::new(0xfe).with_subclass(1).with_protocol(2));
        // The same identity: the runtime interface of the application does not match.
        let (_, mut provider) = self::device("! reopen 0483:df11 class=fe/01/01\n");
        assert!(matches!(
            block_on(provider.open(&dfu_mode, TIMEOUT)),
            Err(TransportError::Replay { line: 2, .. })
        ));
        let (_, mut provider) = self::device("! reopen 0483:df11 class=fe/01/02\n");
        block_on(provider.open(&dfu_mode, TIMEOUT)).unwrap();
        provider.finish().unwrap();
        // A line that does not write the protocol counts it as 0.
        let (_, mut provider) = self::device("! reopen 0483:df11 class=fe/01\n");
        assert!(block_on(provider.open(&dfu_mode, TIMEOUT)).is_err());
    }

    #[test]
    fn a_request_above_65535_bytes_is_refused_before_the_transcript() {
        let (mut device, provider) = device("> reset\n");
        let mut buffer = alloc::vec![0u8; 65536];
        for error in [
            block_on(device.control_in(dfu(3, 0), &mut buffer, TIMEOUT)).unwrap_err(),
            block_on(device.control_out(dfu(1, 0), &buffer, TIMEOUT)).unwrap_err(),
        ] {
            match error {
                TransportError::Io { message } => {
                    assert!(message.contains("at most 65535 bytes"), "{message}");
                }
                other => panic!("{other:?}"),
            }
        }
        // The refusals consumed nothing: the transcript still expects its first call.
        assert!(provider.finish().is_err());
        block_on(device.reset()).unwrap();
        provider.finish().unwrap();
    }

    #[test]
    fn a_sleep_matches_in_whole_milliseconds() {
        let (mut device, provider) = device("! sleep 1\n");
        block_on(device.sleep(Duration::from_micros(1500)));
        provider.finish().unwrap();
        let (mut device, provider) = self::device("! sleep 2\n");
        block_on(device.sleep(Duration::from_micros(1500)));
        assert!(provider.finish().is_err());
    }

    #[test]
    fn a_long_write_that_does_not_match_is_shortened_in_the_message() {
        let (mut device, _) = device("> out class interface 01 0000 0000 00\n");
        let data = [0xabu8; 2048];
        // Another request: the message shows the call that the host made.
        match block_on(device.control_out(dfu(2, 0), &data, TIMEOUT)) {
            Err(TransportError::Replay { message, .. }) => {
                assert!(message.len() < 600, "{} bytes of message", message.len());
                assert!(
                    message.contains("and 1984 more bytes (2048 in all)"),
                    "{message}"
                );
                assert_eq!(message.matches("ab").count(), 64);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn disconnect_then_reopen() {
        let (mut device, mut provider) = device(
            "> reset\n! disconnect\n! reopen 0483:df11 other\n> select 0 0\n\
             ! open-fails not-granted\n! open-fails not-found\n",
        );
        let filter = UsbFilter::from(DeviceFilter {
            vendor: 0x0483,
            product: Some(0xdf11),
            serial_number: None,
        });
        block_on(async {
            assert_eq!(device.reset().await, Err(TransportError::Disconnected));
            let mut reopened = provider.open(&filter, TIMEOUT).await.unwrap();
            assert_eq!(reopened.identity().serial_number.as_deref(), Some("other"));
            reopened.select_interface(0, 0).await.unwrap();
            assert!(matches!(
                provider.open(&filter, TIMEOUT).await,
                Err(TransportError::NotGranted { .. })
            ));
            assert!(matches!(
                provider.open(&filter, TIMEOUT).await,
                Err(TransportError::NotFound { .. })
            ));
        });
        provider.finish().unwrap();
        // A device that the filter does not select is a divergence.
        let (_, mut provider) = self::device("! reopen 1209:0001\n");
        assert!(matches!(
            block_on(provider.open(&filter, TIMEOUT)),
            Err(TransportError::Replay { line: 2, .. })
        ));
    }
}
