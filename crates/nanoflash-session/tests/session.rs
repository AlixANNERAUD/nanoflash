//! Sessions against a fake device on a virtual clock.

use nanoflash_layout::transport::{
    Clock, Duration, SerialPort, Signals, TransportError, UsbIdentity,
};
use nanoflash_session::{Error, Pattern, Session, SessionOptions};
use nanoflash_testing::{TimedPort, VirtualClock};
use pollster::block_on;

fn ms(count: u64) -> Duration {
    Duration::from_millis(count)
}

fn pattern(text: &str) -> Pattern {
    Pattern::new(text).unwrap()
}

fn session(port: TimedPort, clock: &VirtualClock) -> Session<TimedPort, VirtualClock> {
    Session::new(port, clock.clone())
}

#[test]
fn expect_returns_the_text_before_the_match_and_the_match() {
    let clock = VirtualClock::new();
    let port = TimedPort::new(clock.clone())
        .send_at(ms(100), b"boot\r\nvalue=")
        .send_at(ms(200), b"42\r\nready> ");
    let mut session = session(port, &clock);
    let found = block_on(session.expect(&pattern(r"value=(\d+)"), ms(1000))).unwrap();
    assert_eq!(found.before, "boot\r\n");
    assert_eq!(found.matched, "value=42");
    assert_eq!(found.groups, [Some("42".to_string())]);
    // The text after the match waits for the next call.
    let next = block_on(session.expect(&pattern("ready> "), ms(1000))).unwrap();
    assert_eq!(next.before, "\r\n");
}

#[test]
fn a_match_can_span_two_reads() {
    let clock = VirtualClock::new();
    let port = TimedPort::new(clock.clone())
        .send_at(ms(10), b"log")
        .send_at(ms(20), b"in: ");
    let mut session = session(port, &clock);
    block_on(session.expect(&pattern("login: "), ms(100))).unwrap();
}

#[test]
fn send_writes_the_text() {
    let clock = VirtualClock::new();
    let mut session = session(TimedPort::new(clock.clone()), &clock);
    block_on(session.send("help\r")).unwrap();
    block_on(session.send_bytes(&[0x03])).unwrap();
    assert_eq!(session.into_port().written_bytes(), b"help\r\x03");
}

#[test]
fn the_time_limit_holds_while_the_device_sends_text_that_does_not_match() {
    let clock = VirtualClock::new();
    let mut port = TimedPort::new(clock.clone());
    // A line every 100 ms for 10 s: the device never goes quiet.
    for step in 0..100 {
        port = port.send_at(ms(100 * step), b"noise\r\n");
    }
    let mut session = session(port, &clock);
    let error = block_on(session.expect(&pattern("never"), ms(1000))).unwrap_err();
    let Error::Timeout {
        pattern,
        timeout_ms,
        received,
    } = &error
    else {
        panic!("expected a timeout, got {error:?}");
    };
    assert_eq!(pattern, "never");
    assert_eq!(*timeout_ms, 1000);
    assert!(received.ends_with("noise\r\n"), "{received}");
    assert!(
        clock.now() >= ms(1000) && clock.now() < ms(1200),
        "{:?}",
        clock.now()
    );
    // The message names the pattern, the limit and the last text.
    let message = error.to_string();
    assert!(message.contains("\"never\""), "{message}");
    assert!(message.contains("1000 ms"), "{message}");
    assert!(message.contains("noise\\r\\n"), "{message}");
}

#[test]
fn the_text_in_an_error_is_bounded() {
    let clock = VirtualClock::new();
    let port = TimedPort::new(clock.clone()).send_at(ms(10), &vec![b'x'; 5000]);
    let mut session = session(port, &clock);
    let Error::Timeout { received, .. } =
        block_on(session.expect(&pattern("y"), ms(100))).unwrap_err()
    else {
        panic!("expected a timeout");
    };
    assert_eq!(received.len(), nanoflash_session::EXCERPT_LIMIT + 3);
    assert!(received.starts_with("..."));
}

#[test]
fn a_timeout_of_zero_looks_at_the_text_that_waits_once() {
    let clock = VirtualClock::new();
    let port = TimedPort::new(clock.clone()).send_at(Duration::ZERO, b"ready");
    let mut session = session(port, &clock);
    // The text is still in the port: the first call reads nothing.
    assert!(block_on(session.expect(&pattern("ready"), Duration::ZERO)).is_err());
    // After a read gave it to the session, a limit of zero finds it.
    assert!(block_on(session.expect(&pattern("rea"), ms(10))).is_ok());
}

#[test]
fn a_disconnect_is_an_error_that_names_the_pattern() {
    let clock = VirtualClock::new();
    let port = TimedPort::new(clock.clone())
        .send_at(ms(10), b"partial")
        .leave_at(ms(50));
    let mut session = session(port, &clock);
    let error = block_on(session.expect(&pattern("login: "), ms(1000))).unwrap_err();
    assert_eq!(
        error,
        Error::Disconnected {
            waiting_for: Some("login: ".to_string()),
            received: "partial".to_string(),
        }
    );
    let message = error.to_string();
    assert!(
        message.contains("\"login: \"") && message.contains("\"partial\""),
        "{message}"
    );
}

#[test]
fn a_write_that_finds_the_device_gone_is_a_disconnect() {
    struct Gone;
    impl SerialPort for Gone {
        async fn read(&mut self, _: &mut [u8], _: Duration) -> Result<usize, TransportError> {
            Ok(0)
        }
        async fn write(&mut self, _: &[u8]) -> Result<(), TransportError> {
            Err(TransportError::Disconnected)
        }
        async fn set_baud_rate(&mut self, _: u32) -> Result<(), TransportError> {
            Ok(())
        }
        async fn set_signals(&mut self, _: Signals) -> Result<(), TransportError> {
            Ok(())
        }
        async fn sleep(&mut self, _: Duration) {}
        fn identity(&self) -> Option<UsbIdentity> {
            None
        }
    }
    let mut session = Session::new(Gone, VirtualClock::new());
    assert!(matches!(
        block_on(session.send("x")),
        Err(Error::Disconnected {
            waiting_for: None,
            ..
        })
    ));
}

#[test]
fn another_port_error_is_a_transport_error() {
    struct Broken;
    impl SerialPort for Broken {
        async fn read(&mut self, _: &mut [u8], _: Duration) -> Result<usize, TransportError> {
            Err(TransportError::Io {
                message: "parity".to_string(),
            })
        }
        async fn write(&mut self, _: &[u8]) -> Result<(), TransportError> {
            Ok(())
        }
        async fn set_baud_rate(&mut self, _: u32) -> Result<(), TransportError> {
            Ok(())
        }
        async fn set_signals(&mut self, _: Signals) -> Result<(), TransportError> {
            Ok(())
        }
        async fn sleep(&mut self, _: Duration) {}
        fn identity(&self) -> Option<UsbIdentity> {
            None
        }
    }
    let mut session = Session::new(Broken, VirtualClock::new());
    let error = block_on(session.expect(&pattern("x"), ms(100))).unwrap_err();
    assert!(
        matches!(&error, Error::Transport { message } if message.contains("parity")),
        "{error:?}"
    );
}

#[test]
fn a_port_that_does_not_wait_and_a_clock_that_does_not_move_end_in_an_error() {
    struct Impatient;
    impl SerialPort for Impatient {
        async fn read(&mut self, _: &mut [u8], _: Duration) -> Result<usize, TransportError> {
            Ok(0)
        }
        async fn write(&mut self, _: &[u8]) -> Result<(), TransportError> {
            Ok(())
        }
        async fn set_baud_rate(&mut self, _: u32) -> Result<(), TransportError> {
            Ok(())
        }
        async fn set_signals(&mut self, _: Signals) -> Result<(), TransportError> {
            Ok(())
        }
        async fn sleep(&mut self, _: Duration) {}
        fn identity(&self) -> Option<UsbIdentity> {
            None
        }
    }
    let mut session = Session::new(Impatient, VirtualClock::new());
    let error = block_on(session.expect(&pattern("x"), ms(100))).unwrap_err();
    assert!(matches!(error, Error::ClockStopped { .. }), "{error:?}");
}

#[test]
fn the_buffer_is_bounded_and_the_dropped_bytes_are_counted() {
    let clock = VirtualClock::new();
    let port = TimedPort::new(clock.clone()).send_at(ms(10), &vec![b'a'; 10_000]);
    let options = SessionOptions::default().with_buffer_limit(2048);
    let mut session = Session::with_options(port, clock.clone(), &options);
    assert!(block_on(session.expect(&pattern("zzz"), ms(100))).is_err());
    assert_eq!(session.received().len(), 2048);
    assert_eq!(session.dropped(), 10_000 - 2048);
}

// The quiet helper.

const LOGIN: &str = "login: ";

fn helper(
    session: &mut Session<TimedPort, VirtualClock>,
    answer: &str,
    quiet: u64,
    timeout: u64,
) -> Result<nanoflash_session::Match, Error> {
    block_on(session.answer_when_quiet(&pattern(LOGIN), answer, ms(quiet), ms(timeout)))
}

#[test]
fn a_device_that_boots_slowly_gets_one_answer_after_it_is_quiet() {
    let clock = VirtualClock::new();
    // The script is ready at time 0 and the device is not: boot messages until 800 ms, the prompt
    // at 1500 ms.
    let port = TimedPort::new(clock.clone())
        .send_at(ms(0), b"ROM v1\r\n")
        .send_at(ms(300), b"loading\r\n")
        .send_at(ms(800), b"kernel up\r\n")
        .send_at(ms(1500), b"login: ");
    let mut session = session(port, &clock);
    let found = helper(&mut session, "root\r", 500, 5000).unwrap();
    assert_eq!(found.matched, LOGIN);
    assert_eq!(found.before, "ROM v1\r\nloading\r\nkernel up\r\n");
    let port = session.into_port();
    // One write, after the quiet time that follows the prompt.
    assert_eq!(port.written(), [(ms(2000), b"root\r".to_vec())]);
}

#[test]
fn nothing_is_sent_while_the_device_is_not_quiet() {
    let clock = VirtualClock::new();
    // The prompt is the last text, but a byte comes every 400 ms, which is less than the quiet
    // time: the answer waits for the end of the burst.
    let mut port = TimedPort::new(clock.clone());
    for step in 0..5 {
        port = port.send_at(ms(400 * step), b"login: ");
    }
    let mut session = session(port, &clock);
    helper(&mut session, "root\r", 500, 5000).unwrap();
    let port = session.into_port();
    assert_eq!(port.written(), [(ms(1600 + 500), b"root\r".to_vec())]);
}

#[test]
fn a_prompt_that_is_printed_twice_is_answered_once() {
    let clock = VirtualClock::new();
    let port = TimedPort::new(clock.clone())
        .send_at(ms(1000), b"login: ")
        .send_at(ms(1200), b"login: ");
    let mut session = session(port, &clock);
    let found = helper(&mut session, "root\r", 500, 5000).unwrap();
    assert_eq!(found.before, LOGIN);
    let port = session.into_port();
    assert_eq!(port.written(), [(ms(1700), b"root\r".to_vec())]);
}

#[test]
fn a_stale_prompt_is_not_answered() {
    let clock = VirtualClock::new();
    // The device prints a prompt, then goes on with its boot. The first prompt is stale when
    // the device is quiet at 1600 ms. The device prints a new one at 3000 ms.
    let port = TimedPort::new(clock.clone())
        .send_at(ms(1000), b"login: ")
        .send_at(ms(1100), b"starting network\r\n")
        .send_at(ms(3000), b"login: ");
    let mut session = session(port, &clock);
    helper(&mut session, "root\r", 500, 5000).unwrap();
    let port = session.into_port();
    assert_eq!(port.written(), [(ms(3500), b"root\r".to_vec())]);
}

#[test]
fn a_prompt_that_never_comes_is_a_timeout_and_nothing_is_sent() {
    let clock = VirtualClock::new();
    let port = TimedPort::new(clock.clone())
        .send_at(ms(100), b"login: ")
        .send_at(ms(200), b"panic\r\n");
    let mut session = session(port, &clock);
    let error = helper(&mut session, "root\r", 300, 2000).unwrap_err();
    let Error::Timeout { received, .. } = &error else {
        panic!("expected a timeout, got {error:?}");
    };
    assert_eq!(received, "login: panic\r\n");
    assert!(session.into_port().written().is_empty());
}

#[test]
fn the_same_prompt_is_never_answered_twice() {
    let clock = VirtualClock::new();
    let port = TimedPort::new(clock.clone())
        .send_at(ms(100), b"login: ")
        .reply_to(b"root\r", ms(50), b"Password: ");
    let mut session = session(port, &clock);
    helper(&mut session, "root\r", 200, 5000).unwrap();
    // A second call for the same prompt waits for a new one: the old one was taken.
    assert!(matches!(
        helper(&mut session, "root\r", 200, 1000),
        Err(Error::Timeout { .. })
    ));
    let port = session.into_port();
    assert_eq!(port.written_bytes(), b"root\r");
}

#[test]
fn two_prompts_in_a_row_are_answered_in_order() {
    let clock = VirtualClock::new();
    let port = TimedPort::new(clock.clone())
        .send_at(ms(100), b"login: ")
        .reply_to(b"root\r", ms(50), b"Password: ")
        .reply_to(b"secret\r", ms(50), b"# ");
    let mut session = session(port, &clock);
    helper(&mut session, "root\r", 200, 5000).unwrap();
    block_on(session.answer_when_quiet(&pattern("Password: "), "secret\r", ms(200), ms(5000)))
        .unwrap();
    block_on(session.expect(&pattern("# "), ms(1000))).unwrap();
    assert_eq!(session.into_port().written_bytes(), b"root\rsecret\r");
}

#[test]
fn a_disconnect_while_waiting_for_quiet_sends_nothing() {
    let clock = VirtualClock::new();
    let port = TimedPort::new(clock.clone())
        .send_at(ms(100), b"login: ")
        .leave_at(ms(200));
    let mut session = session(port, &clock);
    let error = helper(&mut session, "root\r", 500, 5000).unwrap_err();
    assert!(matches!(error, Error::Disconnected { .. }), "{error:?}");
    assert!(session.into_port().written().is_empty());
}

#[test]
fn the_text_before_the_prompt_stays_out_of_the_next_wait() {
    let clock = VirtualClock::new();
    let port = TimedPort::new(clock.clone())
        .send_at(ms(100), b"noise login: ")
        .reply_to(b"root\r", ms(10), b"ok\r\n");
    let mut session = session(port, &clock);
    helper(&mut session, "root\r", 200, 5000).unwrap();
    let found = block_on(session.expect(&pattern("ok"), ms(1000))).unwrap();
    // Nothing of the first text comes back.
    assert_eq!(found.before, "");
}

#[test]
fn time_between_two_calls_is_not_quiet_time() {
    let clock = VirtualClock::new();
    let port = TimedPort::new(clock.clone())
        .send_at(ms(10), b"boot login: ")
        .send_at(ms(500), b"starting network\r\n")
        .send_at(ms(3000), LOGIN.as_bytes());
    let mut session = session(port, &clock);
    block_on(session.expect(&pattern("boot "), ms(100))).unwrap();
    // The prompt waits in the session and the next text waits in the port.
    clock.advance(ms(1000));
    helper(&mut session, "root\r", 500, 5000).unwrap();
    let port = session.into_port();
    assert_eq!(port.written(), [(ms(3500), b"root\r".to_vec())]);
}

#[test]
fn a_prompt_from_before_a_send_waits_for_the_reply() {
    let clock = VirtualClock::new();
    let port = TimedPort::new(clock.clone())
        .send_at(ms(10), b"boot login: ")
        .reply_to(b"x\r", ms(100), b"busy\r\n")
        .send_at(ms(3000), LOGIN.as_bytes());
    let mut session = session(port, &clock);
    block_on(session.expect(&pattern("boot "), ms(100))).unwrap();
    clock.advance(ms(1000));
    block_on(session.send("x\r")).unwrap();
    helper(&mut session, "root\r", 500, 5000).unwrap();
    let port = session.into_port();
    assert_eq!(port.written().last(), Some(&(ms(3500), b"root\r".to_vec())));
}

#[test]
fn keys_in_transit_to_a_device_that_boots_slowly_get_one_answer() {
    let clock = VirtualClock::new();
    // The host sends keys at time 0. The device reads them late: it prints a prompt for each
    // one, at 2000 ms and after.
    let port = TimedPort::new(clock.clone())
        .send_at(ms(0), b"ROM v1\r\n")
        .send_at(ms(900), b"loading\r\n")
        .reply_to(b"\r", ms(2000), b"login: ")
        .reply_to(b"\r", ms(2100), b"\r\nlogin: ")
        .reply_to(b"\r", ms(2200), b"\r\nlogin: ");
    let mut session = session(port, &clock);
    block_on(session.send("\r\r\r")).unwrap();
    // The fake device prints one prompt for each of the three keys.
    let found = helper(&mut session, "root\r", 1500, 10_000).unwrap();
    assert_eq!(found.matched, LOGIN);
    assert!(found.before.ends_with("login: \r\n"), "{:?}", found.before);
    let port = session.into_port();
    assert_eq!(
        port.written(),
        [
            (ms(0), b"\r\r\r".to_vec()),
            (ms(2200 + 1500), b"root\r".to_vec())
        ]
    );
}

#[test]
fn a_device_that_never_stops_while_the_clock_stands_still_ends_in_an_error() {
    struct Endless;
    impl SerialPort for Endless {
        async fn read(&mut self, buffer: &mut [u8], _: Duration) -> Result<usize, TransportError> {
            buffer[0] = b'x';
            Ok(1)
        }
        async fn write(&mut self, _: &[u8]) -> Result<(), TransportError> {
            Ok(())
        }
        async fn set_baud_rate(&mut self, _: u32) -> Result<(), TransportError> {
            Ok(())
        }
        async fn set_signals(&mut self, _: Signals) -> Result<(), TransportError> {
            Ok(())
        }
        async fn sleep(&mut self, _: Duration) {}
        fn identity(&self) -> Option<UsbIdentity> {
            None
        }
    }
    let options = SessionOptions::default().with_buffer_limit(1024);
    let mut session = Session::with_options(Endless, VirtualClock::new(), &options);
    let error = block_on(session.expect(&pattern("y"), ms(100))).unwrap_err();
    assert!(matches!(error, Error::ClockStopped { .. }), "{error:?}");
    let mut session = Session::new(Endless, VirtualClock::new());
    let error =
        block_on(session.answer_when_quiet(&pattern("y"), "z", ms(10), ms(100))).unwrap_err();
    assert!(matches!(error, Error::ClockStopped { .. }), "{error:?}");
}

#[test]
fn a_quiet_time_longer_than_the_limit_ends_at_the_limit() {
    let clock = VirtualClock::new();
    let port = TimedPort::new(clock.clone()).send_at(ms(10), LOGIN.as_bytes());
    let mut session = session(port, &clock);
    assert!(matches!(
        helper(&mut session, "root\r", 5000, 1000),
        Err(Error::Timeout { .. })
    ));
    assert_eq!(clock.now(), ms(1000));
    assert!(session.into_port().written().is_empty());
}
