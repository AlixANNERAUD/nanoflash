use super::*;
use alloc::format;
use alloc::string::ToString;
use nanoflash_testing::{UsbReplayDevice, UsbReplayProvider, UsbTranscript, replay_usb};
use pollster::block_on;

fn session(text: &str) -> (UsbReplayDevice, UsbReplayProvider) {
    let text = format!("! identity 0483:df11\n{text}");
    replay_usb(UsbTranscript::parse(&text).unwrap())
}

/// The lines of one `DFU_GETSTATUS` that answers `bytes`.
fn status(bytes: &str) -> String {
    format!("> in class interface 03 0000 0000 len 6\n< {bytes}\n")
}

const WHAT: &dyn Fn() -> String = &|| "writing block 2 at 0x08000000".to_string();

fn message(error: &Error) -> String {
    match error {
        Error::Dfu { message, .. } => message.clone(),
        other => other.to_string(),
    }
}

#[test]
fn decodes_the_status_of_a_device() {
    let (mut device, provider) = session(&status("00 64 01 00 04 00"));
    let report = block_on(get_status(&mut device, 0)).unwrap();
    assert_eq!(report.status, Status::Ok);
    assert_eq!(report.state, State::DownloadBusy);
    // The poll timeout has 24 bits, little endian: 0x000164 ms.
    assert_eq!(report.poll_timeout, 0x164);
    provider.finish().unwrap();
    let (mut device, _) = session(&status("00 ff ff ff 07 00"));
    assert_eq!(
        block_on(get_status(&mut device, 0)).unwrap().poll_timeout,
        0xff_ffff
    );
}

#[test]
fn the_interface_number_is_the_index_of_the_request() {
    let (mut device, provider) =
        session("> in class interface 03 0000 0003 len 6\n< 00 00 00 00 02 00\n");
    block_on(get_status(&mut device, 3)).unwrap();
    provider.finish().unwrap();
}

#[test]
fn refuses_answers_that_are_not_a_status() {
    // A length other than 6, an unknown status and an unknown state.
    for (bytes, expected) in [
        ("00 00 00 00 02", "with 5 bytes instead of 6"),
        ("", "with 0 bytes"),
        ("10 00 00 00 02 00", "unknown DFU status 0x10"),
        ("00 00 00 00 0b 00", "unknown DFU state 0x0b"),
    ] {
        let (mut device, _) = session(&status(bytes));
        let error = block_on(get_status(&mut device, 0)).unwrap_err();
        assert!(message(&error).contains(expected), "{bytes}: {error}");
    }
}

#[test]
fn a_stall_and_a_disconnection_are_transport_errors() {
    for (directive, expected) in [
        ("stall", TransportError::Stall),
        ("disconnect", TransportError::Disconnected),
    ] {
        let (mut device, _) = session(&format!(
            "> in class interface 03 0000 0000 len 6\n! {directive}\n"
        ));
        match block_on(get_status(&mut device, 0)).unwrap_err() {
            Error::Transport { error, during } => {
                assert_eq!(error, expected);
                assert_eq!(during.as_deref(), Some("reading the DFU status"));
            }
            other => panic!("{other}"),
        }
    }
}

#[test]
fn sends_the_requests_of_dfu() {
    let (mut device, provider) = session(
        "> out class interface 01 0005 0000 01 02 03\n\
         > out class interface 01 0000 0000\n\
         > in class interface 02 0002 0000 len 4\n< aa bb cc dd\n\
         > out class interface 04 0000 0000\n\
         > out class interface 06 0000 0000\n\
         > out class interface 00 03e8 0000\n",
    );
    block_on(async {
        download(&mut device, 0, 5, &[1, 2, 3]).await.unwrap();
        download(&mut device, 0, 0, &[]).await.unwrap();
        let mut buffer = [0u8; 4];
        assert_eq!(upload(&mut device, 0, 2, &mut buffer).await.unwrap(), 4);
        assert_eq!(buffer, [0xaa, 0xbb, 0xcc, 0xdd]);
        clear_status(&mut device, 0).await.unwrap();
        abort(&mut device, 0).await.unwrap();
        detach(&mut device, 0, 1000).await.unwrap();
    });
    provider.finish().unwrap();
}

#[test]
fn waits_for_the_poll_timeout_of_a_busy_device() {
    // The device writes for 100 ms, then for 30 ms, then waits for the next block.
    let (mut device, provider) = session(&format!(
        "{}! sleep 100\n{}! sleep 30\n{}",
        status("00 64 00 00 04 00"),
        status("00 1e 00 00 03 00"),
        status("00 00 00 00 05 00"),
    ));
    let report = block_on(wait_for(
        &mut device,
        0,
        &[State::DownloadIdle],
        Budget::BLOCK,
        WHAT,
    ))
    .unwrap();
    assert_eq!(report.state, State::DownloadIdle);
    provider.finish().unwrap();
}

#[test]
fn a_device_that_is_ready_is_not_waited_for() {
    let (mut device, provider) = session(&status("00 64 00 00 05 00"));
    block_on(wait_for(
        &mut device,
        0,
        &[State::DownloadIdle],
        Budget::BLOCK,
        WHAT,
    ))
    .unwrap();
    provider.finish().unwrap();
}

#[test]
fn the_largest_poll_timeout_is_capped_by_the_budget() {
    // 2^24 - 1 ms is 4.6 hours. The device sleeps 2 s, the whole budget of a block, then the
    // next busy answer ends the wait.
    let (mut device, provider) = session(&format!(
        "{}! sleep 2000\n{}",
        status("00 ff ff ff 04 00"),
        status("00 ff ff ff 04 00"),
    ));
    let error = block_on(wait_for(
        &mut device,
        0,
        &[State::DownloadIdle],
        Budget::BLOCK,
        WHAT,
    ))
    .unwrap_err();
    let text = message(&error);
    assert!(text.contains("stayed busy for 2000 ms"), "{text}");
    assert!(text.contains("writing block 2 at 0x08000000"), "{text}");
    provider.finish().unwrap();
}

#[test]
fn the_cap_of_one_sleep_is_five_seconds() {
    let (mut device, provider) = session(&format!(
        "{}! sleep 5000\n{}",
        status("00 ff ff ff 04 00"),
        status("00 00 00 00 05 00"),
    ));
    block_on(wait_for(
        &mut device,
        0,
        &[State::DownloadIdle],
        Budget::ERASE,
        WHAT,
    ))
    .unwrap();
    provider.finish().unwrap();
}

#[test]
fn a_busy_device_that_asks_for_no_wait_is_asked_until_the_time_is_over() {
    // The device says 0 ms. The host sleeps 5 ms between two requests: 20 sleeps fill 100 ms.
    let budget = Budget {
        time: Duration::from_millis(100),
    };
    let mut text = String::new();
    for _ in 0..20 {
        text.push_str(&status("00 00 00 00 04 00"));
        text.push_str("! sleep 5\n");
    }
    text.push_str(&status("00 00 00 00 04 00"));
    let (mut device, provider) = session(&text);
    let error = block_on(wait_for(
        &mut device,
        0,
        &[State::DownloadIdle],
        budget,
        WHAT,
    ))
    .unwrap_err();
    assert!(
        message(&error).contains("stayed busy for 100 ms and 21 requests"),
        "{error}"
    );
    provider.finish().unwrap();
}

#[test]
fn a_device_that_says_zero_ms_for_three_seconds_is_waited_for() {
    // An erase of a sector of 128 KiB that reports 0 ms: 600 requests, 5 ms apart. A limit of 256
    // requests would stop it at 1.3 seconds.
    let mut text = String::new();
    for _ in 0..600 {
        text.push_str(&status("00 00 00 00 04 00"));
        text.push_str("! sleep 5\n");
    }
    text.push_str(&status("00 00 00 00 05 00"));
    let (mut device, provider) = session(&text);
    block_on(wait_for(
        &mut device,
        0,
        &[State::DownloadIdle],
        Budget::ERASE,
        WHAT,
    ))
    .unwrap();
    provider.finish().unwrap();
}

#[test]
fn stops_when_the_time_of_the_budget_is_over() {
    let budget = Budget {
        time: Duration::from_millis(20),
    };
    let (mut device, provider) = session(&format!(
        "{}! sleep 10\n{}! sleep 10\n{}",
        status("00 0a 00 00 04 00"),
        status("00 0a 00 00 04 00"),
        status("00 0a 00 00 04 00"),
    ));
    let error = block_on(wait_for(
        &mut device,
        0,
        &[State::DownloadIdle],
        budget,
        WHAT,
    ))
    .unwrap_err();
    assert!(
        message(&error).contains("stayed busy for 20 ms and 3 requests"),
        "{error}"
    );
    provider.finish().unwrap();
}

#[test]
fn a_busy_status_can_be_accepted_while_the_device_works() {
    let (mut device, provider) = session(&format!(
        "{}! sleep 10\n{}",
        status("09 0a 00 00 04 00"),
        status("00 00 00 00 02 00"),
    ));
    let report = block_on(wait_for_with_status(
        &mut device,
        0,
        &[State::Idle],
        Status::NotDone,
        Budget::BLOCK,
        WHAT,
    ))
    .unwrap();
    assert_eq!(report.state, State::Idle);
    provider.finish().unwrap();
}

#[test]
fn a_stall_while_the_device_is_busy_is_a_busy_answer() {
    // The STM32L4 stalls the status request while it erases. The host waits the poll timeout of
    // the last answer and asks again.
    let stall = "> in class interface 03 0000 0000 len 6\n! stall\n";
    let (mut device, provider) = session(&format!(
        "{}! sleep 10\n{stall}! sleep 10\n{stall}! sleep 10\n{}",
        status("00 0a 00 00 04 00"),
        status("00 00 00 00 05 00"),
    ));
    block_on(wait_for(
        &mut device,
        0,
        &[State::DownloadIdle],
        Budget::BLOCK,
        WHAT,
    ))
    .unwrap();
    provider.finish().unwrap();
}

#[test]
fn a_stall_is_an_error_when_the_device_did_not_say_busy_or_stalls_too_often() {
    let stall = "> in class interface 03 0000 0000 len 6\n! stall\n";
    // No busy answer before: the stall is the answer.
    let (mut device, _) = session(stall);
    let error = block_on(wait_for(
        &mut device,
        0,
        &[State::DownloadIdle],
        Budget::BLOCK,
        WHAT,
    ))
    .unwrap_err();
    assert!(matches!(error, Error::Transport { .. }), "{error}");
    // The last answer said 0 ms.
    let (mut device, _) = session(&format!(
        "{}! sleep 5\n{stall}",
        status("00 00 00 00 04 00")
    ));
    assert!(
        block_on(wait_for(
            &mut device,
            0,
            &[State::DownloadIdle],
            Budget::BLOCK,
            WHAT
        ))
        .is_err()
    );
    // Four stalls in a row.
    let mut text = status("00 0a 00 00 04 00");
    for index in 0..4 {
        if index < 3 {
            text.push_str("! sleep 10\n");
        }
        text.push_str(stall);
    }
    let (mut device, _) = session(&text);
    let error = block_on(wait_for(
        &mut device,
        0,
        &[State::DownloadIdle],
        Budget::BLOCK,
        WHAT,
    ))
    .unwrap_err();
    assert!(matches!(error, Error::Transport { .. }), "{error}");
}

#[test]
fn a_status_that_dfu_does_not_define_in_dfu_error_can_be_cleared() {
    let (mut device, provider) = session(&format!(
        "{}> out class interface 04 0000 0000\n> out class interface 06 0000 0000\n{}",
        status("a5 00 00 00 0a 00"),
        status("00 00 00 00 02 00"),
    ));
    block_on(to_idle(&mut device, 0)).unwrap();
    provider.finish().unwrap();
    // The message names the code.
    let (mut device, _) = session(&status("a5 00 00 00 0a 00"));
    let error = block_on(wait_for(
        &mut device,
        0,
        &[State::DownloadIdle],
        Budget::BLOCK,
        WHAT,
    ))
    .unwrap_err();
    assert!(message(&error).contains("0xa5"), "{error}");
}

#[test]
fn a_device_error_is_reported_with_its_status() {
    let (mut device, _) = session(&status("07 00 00 00 0a 00"));
    let error = block_on(wait_for(
        &mut device,
        0,
        &[State::DownloadIdle],
        Budget::BLOCK,
        WHAT,
    ))
    .unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device);
    let text = message(&error);
    assert!(text.contains("errVERIFY"), "{text}");
    assert!(text.contains("writing block 2 at 0x08000000"), "{text}");
}

#[test]
fn a_state_that_cannot_follow_a_download_is_an_error() {
    for (bytes, name) in [
        ("00 00 00 00 02 00", "dfuIDLE"),
        ("00 00 00 00 09 00", "dfuUPLOAD-IDLE"),
    ] {
        let (mut device, _) = session(&status(bytes));
        let error = block_on(wait_for(
            &mut device,
            0,
            &[State::DownloadIdle],
            Budget::BLOCK,
            WHAT,
        ))
        .unwrap_err();
        assert!(message(&error).contains(name), "{error}");
    }
}

#[test]
fn the_manifestation_ends_in_one_of_two_states() {
    let expected = [State::Idle, State::ManifestWaitReset];
    for last in ["00 00 00 00 02 00", "00 00 00 00 08 00"] {
        let (mut device, provider) = session(&format!(
            "{}! sleep 50\n{}! sleep 50\n{}",
            status("00 32 00 00 06 00"),
            status("00 32 00 00 07 00"),
            status(last),
        ));
        block_on(wait_for(
            &mut device,
            0,
            &expected,
            Budget::MANIFESTATION,
            WHAT,
        ))
        .unwrap();
        provider.finish().unwrap();
    }
}

#[test]
fn an_idle_device_needs_no_request_to_reach_the_idle_state() {
    let (mut device, provider) = session(&status("00 00 00 00 02 00"));
    block_on(to_idle(&mut device, 0)).unwrap();
    provider.finish().unwrap();
}

#[test]
fn clears_an_error_and_aborts_an_open_transfer() {
    let (mut device, provider) = session(&format!(
        "{}> out class interface 04 0000 0000\n> out class interface 06 0000 0000\n{}",
        status("07 00 00 00 0a 00"),
        status("00 00 00 00 02 00"),
    ));
    block_on(to_idle(&mut device, 0)).unwrap();
    provider.finish().unwrap();
    let (mut device, provider) = session(&format!(
        "{}> out class interface 06 0000 0000\n{}",
        status("00 00 00 00 09 00"),
        status("00 00 00 00 02 00"),
    ));
    block_on(to_idle(&mut device, 0)).unwrap();
    provider.finish().unwrap();
}

#[test]
fn gives_up_after_three_corrections() {
    let mut text = String::new();
    for _ in 0..3 {
        text.push_str(&status("07 00 00 00 0a 00"));
        text.push_str("> out class interface 04 0000 0000\n");
        text.push_str("> out class interface 06 0000 0000\n");
    }
    text.push_str(&status("07 00 00 00 0a 00"));
    let (mut device, provider) = session(&text);
    let error = block_on(to_idle(&mut device, 0)).unwrap_err();
    assert!(
        message(&error).contains("did not reach dfuIDLE after 3 attempts"),
        "{error}"
    );
    provider.finish().unwrap();
}

struct HalfClearDevice {
    state: u8,
    status: u8,
    clears: u8,
    aborts: u8,
}

impl UsbDevice for HalfClearDevice {
    async fn control_in(
        &mut self,
        request: ControlRequest,
        buffer: &mut [u8],
        _timeout: Duration,
    ) -> Result<usize, TransportError> {
        if request.request != GET_STATUS {
            return Err(TransportError::Stall);
        }
        let bytes = [self.status, 0, 0, 0, self.state, 0];
        let count = bytes.len().min(buffer.len());
        if let (Some(target), Some(source)) = (buffer.get_mut(..count), bytes.get(..count)) {
            target.copy_from_slice(source);
        }
        Ok(count)
    }

    async fn control_out(
        &mut self,
        request: ControlRequest,
        _data: &[u8],
        _timeout: Duration,
    ) -> Result<(), TransportError> {
        match request.request {
            CLEAR_STATUS => {
                self.status = 0;
                self.clears = self.clears.saturating_add(1);
            }
            ABORT => {
                self.state = 2;
                self.aborts = self.aborts.saturating_add(1);
            }
            _ => return Err(TransportError::Stall),
        }
        Ok(())
    }

    async fn select_interface(
        &mut self,
        _interface: u8,
        _alternate: u8,
    ) -> Result<(), TransportError> {
        Ok(())
    }

    async fn reset(&mut self) -> Result<(), TransportError> {
        Ok(())
    }

    async fn sleep(&mut self, _duration: Duration) {}

    fn identity(&self) -> nanoflash_layout::transport::UsbIdentity {
        nanoflash_layout::transport::UsbIdentity {
            vendor: 0x03eb,
            product: 0x2fef,
            serial_number: None,
        }
    }
}

#[test]
fn to_idle_sends_both_requests_for_an_error_or_an_idle_state_with_an_error_status() {
    for (state, status) in [(10, 0x06), (2, 0x07)] {
        let mut device = HalfClearDevice {
            state,
            status,
            clears: 0,
            aborts: 0,
        };
        block_on(to_idle(&mut device, 0)).unwrap();
        assert_eq!((device.state, device.status), (2, 0));
        assert_eq!((device.clears, device.aborts), (1, 1));
    }
}

#[test]
fn to_idle_retries_when_clear_status_stalls_in_idle_with_an_old_error() {
    let (mut device, provider) = session(&format!(
        "{}> out class interface 04 0000 0000\n! stall\n{}> out class interface 04 0000 0000\n> out class interface 06 0000 0000\n{}",
        status("07 00 00 00 02 00"),
        status("0f 00 00 00 0a 00"),
        status("00 00 00 00 02 00"),
    ));
    block_on(to_idle(&mut device, 0)).unwrap();
    provider.finish().unwrap();
}

#[test]
fn a_device_in_a_run_time_state_must_be_detached_first() {
    for (bytes, name) in [
        ("00 00 00 00 00 00", "appIDLE"),
        ("00 00 00 00 01 00", "appDETACH"),
        ("00 00 00 00 08 00", "dfuMANIFEST-WAIT-RESET"),
    ] {
        let (mut device, _) = session(&status(bytes));
        let error = block_on(to_idle(&mut device, 0)).unwrap_err();
        assert!(message(&error).contains(name), "{error}");
    }
}

#[test]
fn waits_for_a_device_that_is_busy_before_it_is_idle() {
    let (mut device, provider) = session(&format!(
        "{}! sleep 20\n{}",
        status("00 14 00 00 04 00"),
        status("00 00 00 00 02 00"),
    ));
    block_on(to_idle(&mut device, 0)).unwrap();
    provider.finish().unwrap();
}

#[test]
fn every_status_and_state_code_has_a_name() {
    for code in 0..=0x0f {
        assert!(!Status::from_code(code).unwrap().description().is_empty());
    }
    assert!(Status::from_code(0x10).is_none());
    for code in 0..=10 {
        assert!(!State::from_code(code).unwrap().name().is_empty());
    }
    assert!(State::from_code(11).is_none());
}
