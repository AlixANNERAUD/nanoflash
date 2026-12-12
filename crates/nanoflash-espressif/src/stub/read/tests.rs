use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use md5::{Digest, Md5};
use nanoflash_backend::backend::{Backend, Progress, ProgressEvent, Region, Stage};
use nanoflash_backend::error::Error;
use nanoflash_layout::manifest::ResetSequence;
use nanoflash_testing::{ReplayProvider, Transcript, replay};
use pollster::block_on;

use super::{PACKET_SIZE, STUB_COMMAND_SIZE};
use crate::command::{opcode, request, words};
use crate::stub::tests::{GREETING, LOAD, MEM_END_ANSWER, STUB, hex};
use crate::{Chip, EspressifBackend, EspressifOptions, flash_parameters, slip};

/// The flash size of the chip of the tests.
const FLASH_SIZE: u32 = 0x40_0000;

/// The content of the flash at `address`: it has every byte value, SLIP escapes included.
fn flash_byte(address: u32) -> u8 {
    (address.wrapping_mul(2_654_435_761) >> 24) as u8
}

fn flash(offset: u32, length: u32) -> Vec<u8> {
    (offset..offset + length).map(flash_byte).collect()
}

/// A line that the host writes.
fn host(code: u8, data: &[u8]) -> String {
    format!("> {}\n", hex(&slip::encode(&request(code, data, 0))))
}

/// A raw frame that the host writes.
fn host_frame(bytes: &[u8]) -> String {
    format!("> {}\n", hex(&slip::encode(bytes)))
}

/// A raw frame that the chip sends.
fn device_frame(bytes: &[u8]) -> String {
    format!("< {}\n", hex(&slip::encode(bytes)))
}

/// A response of the flasher stub: 2 bytes of status.
fn stub_answer(code: u8, status: u8, error: u8) -> String {
    device_frame(&[0x01, code, 2, 0, 0, 0, 0, 0, status, error])
}

/// A response of the ROM loader: 4 bytes of status.
fn rom_answer(code: u8, data: &[u8]) -> String {
    let mut frame = alloc::vec![0x01, code];
    frame.extend_from_slice(&((data.len() + 4) as u16).to_le_bytes());
    frame.extend_from_slice(&[0; 4]);
    frame.extend_from_slice(data);
    frame.extend_from_slice(&[0; 4]);
    device_frame(&frame)
}

/// The attachment and the parameters of the flash, which follow the start of the stub.
fn attach() -> String {
    format!(
        "{}{}{}{}",
        host(opcode::SPI_ATTACH, &words(&[0])),
        stub_answer(opcode::SPI_ATTACH, 0, 0),
        host(
            opcode::SPI_SET_PARAMS,
            &flash_parameters(Some(u64::from(FLASH_SIZE)))
        ),
        stub_answer(opcode::SPI_SET_PARAMS, 0, 0),
    )
}

/// The start of the stub, up to the parameters of the flash.
fn start() -> String {
    format!("{LOAD}{MEM_END_ANSWER}{GREETING}{}", attach())
}

/// A `READ_FLASH` command that the stub answers with `frames`, one acknowledgement each, then
/// `digest`.
fn read_command(offset: u32, length: u32, frames: &[Vec<u8>], digest: &[u8]) -> String {
    let mut text = host(
        opcode::READ_FLASH,
        &words(&[offset, length, PACKET_SIZE, 1]),
    );
    text.push_str(&stub_answer(opcode::READ_FLASH, 0, 0));
    let mut total: u32 = 0;
    for frame in frames {
        text.push_str(&device_frame(frame));
        total += frame.len() as u32;
        text.push_str(&host_frame(&total.to_le_bytes()));
    }
    text.push_str(&device_frame(digest));
    text
}

/// The frames of `length` bytes of the flash at `offset`.
fn packets(offset: u32, length: u32) -> Vec<Vec<u8>> {
    flash(offset, length)
        .chunks(PACKET_SIZE as usize)
        .map(<[u8]>::to_vec)
        .collect()
}

fn digest_of(offset: u32, length: u32) -> Vec<u8> {
    Md5::digest(flash(offset, length)).to_vec()
}

/// A command whose frames and digest are right.
fn good_command(offset: u32, length: u32) -> String {
    read_command(
        offset,
        length,
        &packets(offset, length),
        &digest_of(offset, length),
    )
}

/// The lines of the ROM loader that read 64 bytes at `offset`.
fn rom_block(offset: u32) -> String {
    let digest: String = Md5::digest(flash(offset, 64))
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!(
        "{}{}{}{}",
        host(opcode::READ_FLASH_SLOW, &words(&[offset, 64])),
        rom_answer(opcode::READ_FLASH_SLOW, &flash(offset, 64)),
        host(opcode::SPI_FLASH_MD5, &words(&[offset, 64, 0, 0])),
        rom_answer(opcode::SPI_FLASH_MD5, digest.as_bytes()),
    )
}

/// The connection of the recorded session of the ESP32-C3 in QEMU, which ends before the stub
/// loads: SYNC, the security information, the attachment, the identifier of the flash and its
/// parameters, at 115200 baud.
fn connection() -> &'static str {
    let text = include_str!("../../../tests/transcripts/stub-esp32c3-qemu.transcript");
    let (connection, _) = text.split_once("> c0 00 05").unwrap();
    connection
}

#[derive(Default)]
struct Recorder {
    messages: Vec<String>,
    events: Vec<ProgressEvent>,
}

impl Progress for Recorder {
    fn report(&mut self, event: ProgressEvent) {
        self.events.push(event);
    }

    fn message(&mut self, text: &str) {
        self.messages.push(text.to_string());
    }
}

struct Outcome {
    result: Result<(), Error>,
    chunks: Vec<(u64, Vec<u8>)>,
    recorder: Recorder,
    provider: ReplayProvider,
    stub_running: bool,
}

/// What the session does at the start: the baud rate of the port and of the plan, and the reset
/// sequence of the board.
struct Setup {
    baud_rate: u32,
    target_baud_rate: u32,
    reset: ResetSequence,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            baud_rate: 115_200,
            target_baud_rate: 115_200,
            reset: ResetSequence::None,
        }
    }
}

/// Reads `region` through `STUB`, on a connected ESP32-C3, over a replay of `text`.
fn run(text: &str, setup: Setup, region: Region) -> Outcome {
    let (port, mut provider) = replay(Transcript::parse(text).unwrap());
    let mut recorder = Recorder::default();
    let mut chunks = Vec::new();
    let (result, stub_running) = {
        let options = EspressifOptions {
            baud_rate: Some(115_200),
            connect_attempts: 1,
            ..EspressifOptions::default()
        };
        let mut backend =
            EspressifBackend::new(port, &mut provider, Some(setup.reset), options).unwrap();
        backend.chip = Some(Chip::Esp32C3);
        backend.flash_size = Some(u64::from(FLASH_SIZE));
        backend.baud_rate = setup.baud_rate;
        backend.target_baud_rate = setup.target_baud_rate;
        let mut sink = |offset: u64, chunk: &[u8]| -> Result<(), String> {
            chunks.push((offset, chunk.to_vec()));
            Ok(())
        };
        let result = block_on(backend.read_through_stub(&STUB, region, &mut sink, &mut recorder));
        (result, backend.stub_running)
    };
    Outcome {
        result,
        chunks,
        recorder,
        provider,
        stub_running,
    }
}

fn region(offset: u64, size: u64) -> Region {
    Region { offset, size }
}

fn invalid(outcome: &Outcome) -> &str {
    match &outcome.result {
        Err(Error::InvalidResponse {
            command: "READ_FLASH",
            message,
        }) => message,
        other => panic!("{other:?}"),
    }
}

#[test]
fn reads_in_frames_of_4096_bytes() {
    // Two whole frames and a short one.
    let text = format!("{}{}", start(), good_command(0x1000, 0x2800));
    let outcome = run(&text, Setup::default(), region(0x1000, 0x2800));
    outcome.result.as_ref().unwrap();
    assert_eq!(outcome.chunks, [(0x1000, flash(0x1000, 0x2800))]);
    outcome.provider.finish().unwrap();
    // The progress never goes back, and the read is complete only when the digest matched.
    let done: Vec<u64> = outcome
        .recorder
        .events
        .iter()
        .map(|event| event.done)
        .collect();
    assert_eq!(done, [0x1000, 0x2000, 0x27FF, 0x2800]);
    assert!(
        outcome
            .recorder
            .events
            .iter()
            .all(|event| event.stage == Stage::Reading && event.total == 0x2800)
    );
}

#[test]
fn a_range_inside_words_gives_the_sink_only_its_bytes() {
    // 0x1002..0x238a is read as 0x1000..0x238c: a frame of 4096 bytes and one of 908.
    let text = format!("{}{}", start(), good_command(0x1000, 0x138C));
    let outcome = run(&text, Setup::default(), region(0x1002, 5000));
    outcome.result.as_ref().unwrap();
    assert_eq!(outcome.chunks, [(0x1002, flash(0x1002, 5000))]);
    outcome.provider.finish().unwrap();
}

#[test]
fn a_command_reads_256_kibibytes_at_most() {
    let size = STUB_COMMAND_SIZE + PACKET_SIZE;
    let text = format!(
        "{}{}{}",
        start(),
        good_command(0, STUB_COMMAND_SIZE),
        good_command(STUB_COMMAND_SIZE, PACKET_SIZE)
    );
    let outcome = run(&text, Setup::default(), region(0, u64::from(size)));
    outcome.result.as_ref().unwrap();
    let sizes: Vec<usize> = outcome
        .chunks
        .iter()
        .map(|(_, chunk)| chunk.len())
        .collect();
    assert_eq!(sizes, [STUB_COMMAND_SIZE as usize, PACKET_SIZE as usize]);
    assert_eq!(outcome.chunks[1].0, u64::from(STUB_COMMAND_SIZE));
    outcome.provider.finish().unwrap();
}

#[test]
fn a_second_read_uses_the_stub_that_runs() {
    // No second load: the second command follows the first one.
    let text = format!(
        "{}{}{}",
        start(),
        good_command(0, 0x1000),
        good_command(0x1000, 0x20)
    );
    let (port, mut provider) = replay(Transcript::parse(&text).unwrap());
    {
        let mut backend = EspressifBackend::new(
            port,
            &mut provider,
            Some(ResetSequence::None),
            EspressifOptions::default(),
        )
        .unwrap();
        backend.chip = Some(Chip::Esp32C3);
        backend.flash_size = Some(u64::from(FLASH_SIZE));
        let mut sink = |_: u64, _: &[u8]| -> Result<(), String> { Ok(()) };
        for (offset, size) in [(0, 0x1000), (0x1000, 0x20)] {
            block_on(backend.read_through_stub(
                &STUB,
                region(offset, size),
                &mut sink,
                &mut Recorder::default(),
            ))
            .unwrap();
        }
    }
    provider.finish().unwrap();
}

/// A `READ_FLASH` command whose last frame in `frames` is the one that is not acknowledged: the
/// host stops there.
fn command_until_the_last_frame(offset: u32, length: u32, frames: &[Vec<u8>]) -> String {
    let (last, acknowledged) = frames.split_last().unwrap();
    let mut text = read_command(offset, length, acknowledged, &[]);
    // `read_command` ends with an empty digest frame: take it away.
    text.truncate(text.len() - device_frame(&[]).len());
    text.push_str(&device_frame(last));
    text
}

#[test]
fn a_short_frame_stops_the_read() {
    let mut frames = packets(0x1000, 0x2800);
    frames.truncate(2);
    frames[1].truncate(100);
    let text = format!(
        "{}{}",
        start(),
        command_until_the_last_frame(0x1000, 0x2800, &frames)
    );
    let outcome = run(&text, Setup::default(), region(0x1000, 0x2800));
    let message = invalid(&outcome);
    assert!(
        message.contains("expected a frame of 4096 bytes of flash at 0x2000")
            && message.contains("got 100 bytes"),
        "{message}"
    );
    // Nothing reaches the sink, and the host sends no acknowledgement of the frame.
    assert!(outcome.chunks.is_empty());
    outcome.provider.finish().unwrap();
}

#[test]
fn a_frame_longer_than_asked_stops_the_read() {
    // The last frame is 2048 bytes: the stub sends 3000.
    let mut frames = packets(0x1000, 0x2800);
    frames[2] = flash(0x3000, 3000);
    let text = format!(
        "{}{}",
        start(),
        command_until_the_last_frame(0x1000, 0x2800, &frames)
    );
    let outcome = run(&text, Setup::default(), region(0x1000, 0x2800));
    let message = invalid(&outcome);
    assert!(
        message.contains("expected a frame of 2048 bytes of flash at 0x3000")
            && message.contains("(the range ends at 0x3800)")
            && message.contains("got 3000 bytes"),
        "{message}"
    );
    assert!(outcome.chunks.is_empty());
    outcome.provider.finish().unwrap();
}

#[test]
fn a_digest_of_another_length_stops_the_read() {
    let text = format!(
        "{}{}",
        start(),
        read_command(0x1000, 0x1000, &packets(0x1000, 0x1000), &[0xAA; 15])
    );
    let outcome = run(&text, Setup::default(), region(0x1000, 0x1000));
    let message = invalid(&outcome);
    assert!(
        message.contains("16 bytes of the MD5 digest") && message.contains("got 15 bytes"),
        "{message}"
    );
    assert!(outcome.chunks.is_empty());
    outcome.provider.finish().unwrap();
}

#[test]
fn a_wrong_digest_reads_again() {
    let wrong = read_command(0x1000, 0x1000, &packets(0x1000, 0x1000), &[0xAA; 16]);
    let text = format!("{}{wrong}{}", start(), good_command(0x1000, 0x1000));
    let outcome = run(&text, Setup::default(), region(0x1000, 0x1000));
    outcome.result.as_ref().unwrap();
    // The sink gets the data once, from the read that matched.
    assert_eq!(outcome.chunks, [(0x1000, flash(0x1000, 0x1000))]);
    outcome.provider.finish().unwrap();
}

#[test]
fn a_wrong_digest_fails_after_three_new_reads() {
    let wrong = read_command(0x1000, 0x1000, &packets(0x1000, 0x1000), &[0xAA; 16]);
    // One read and three new ones.
    let text = format!("{}{}", start(), wrong.repeat(4));
    let outcome = run(&text, Setup::default(), region(0x1000, 0x1000));
    assert_eq!(
        outcome.result,
        Err(Error::ReadChecksumMismatch {
            offset: 0x1000,
            size: 0x1000,
            read: hex_digits(&digest_of(0x1000, 0x1000)),
            computed: "aa".repeat(16),
            checksum: "MD5",
        })
    );
    assert!(outcome.chunks.is_empty());
    outcome.provider.finish().unwrap();
}

fn hex_digits(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn a_silent_stub_stops_the_read() {
    // The stub answers the command, sends one frame, and then nothing.
    let mut text = start();
    text.push_str(&host(
        opcode::READ_FLASH,
        &words(&[0x1000, 0x2000, PACKET_SIZE, 1]),
    ));
    text.push_str(&stub_answer(opcode::READ_FLASH, 0, 0));
    text.push_str(&device_frame(&flash(0x1000, 0x1000)));
    text.push_str(&host_frame(&0x1000_u32.to_le_bytes()));
    text.push_str("! timeout\n");
    let outcome = run(&text, Setup::default(), region(0x1000, 0x2000));
    assert_eq!(
        outcome.result,
        Err(Error::NoResponse {
            command: "READ_FLASH"
        })
    );
    assert!(outcome.chunks.is_empty());
    outcome.provider.finish().unwrap();
}

#[test]
fn a_frame_that_never_ends_stops_the_read() {
    // Bytes without the closing end of a frame: the wait stops at the byte budget.
    let mut text = start();
    text.push_str(&host(
        opcode::READ_FLASH,
        &words(&[0x1000, 0x1000, PACKET_SIZE, 1]),
    ));
    text.push_str(&stub_answer(opcode::READ_FLASH, 0, 0));
    let mut open = alloc::vec![0xC0];
    open.extend(core::iter::repeat_n(0x55, 3 * PACKET_SIZE as usize));
    text.push_str(&format!("< {}\n", hex(&open)));
    let outcome = run(&text, Setup::default(), region(0x1000, 0x1000));
    let message = invalid(&outcome);
    assert!(message.contains("without ending a frame"), "{message}");
    assert!(outcome.chunks.is_empty());
}

#[test]
fn a_refused_command_is_an_error_of_the_stub() {
    let text = format!(
        "{}{}{}",
        start(),
        host(
            opcode::READ_FLASH,
            &words(&[0x1000, 0x1000, PACKET_SIZE, 1])
        ),
        stub_answer(opcode::READ_FLASH, 0xC4, 0)
    );
    let outcome = run(&text, Setup::default(), region(0x1000, 0x1000));
    assert_eq!(
        outcome.result,
        Err(Error::Stub {
            command: "READ_FLASH",
            code: 0xC4
        })
    );
    outcome.provider.finish().unwrap();
}

#[test]
fn the_stub_runs_at_the_baud_rate_that_connect_planned() {
    // The ROM loader goes back to 115200 baud for the load, and the stub switches to 460800.
    let text = format!(
        "{}{}! baud 115200\n! sleep 50\n{}{}{}! baud 460800\n! sleep 50\n{}",
        host(opcode::CHANGE_BAUDRATE, &words(&[115_200, 0])),
        rom_answer(opcode::CHANGE_BAUDRATE, &[]),
        format_args!("{LOAD}{MEM_END_ANSWER}{GREETING}"),
        attach(),
        format_args!(
            "{}{}",
            host(opcode::CHANGE_BAUDRATE, &words(&[460_800, 115_200])),
            stub_answer(opcode::CHANGE_BAUDRATE, 0, 0)
        ),
        good_command(0x1000, 0x1000),
    );
    let setup = Setup {
        baud_rate: 460_800,
        target_baud_rate: 460_800,
        ..Setup::default()
    };
    let outcome = run(&text, setup, region(0x1000, 0x1000));
    outcome.result.as_ref().unwrap();
    outcome.provider.finish().unwrap();
}

#[test]
fn a_chip_that_keeps_115200_baud_changes_nothing() {
    let text = format!("{}{}", start(), good_command(0x1000, 0x1000));
    let outcome = run(&text, Setup::default(), region(0x1000, 0x1000));
    outcome.result.as_ref().unwrap();
    outcome.provider.finish().unwrap();
}

/// A board with the classic reset lines. The fallback needs them: with the reset `none`, the
/// chip does not leave the stub, and nanoflash refuses the stub's answer to `SYNC`: its status
/// has 2 bytes, not the 4 bytes of the ROM loader.
fn classic() -> Setup {
    Setup {
        reset: ResetSequence::EspressifClassic,
        ..Setup::default()
    }
}

/// The lines after a stub that did not start: the reset of the classic sequence into download
/// mode (first attempt), a new connection, and a read of the ROM loader.
fn fallback() -> String {
    format!(
        "! signals dtr=0 rts=0\n! signals dtr=1 rts=1\n! signals dtr=0 rts=1\n! sleep 100\n! signals dtr=1 rts=0\n! sleep 50\n! signals dtr=0 rts=0\n{}{}",
        connection(),
        rom_block(0x1000)
    )
}

fn assert_fell_back(outcome: &Outcome, reason: &str) {
    outcome.result.as_ref().unwrap();
    assert_eq!(outcome.chunks, [(0x1000, flash(0x1000, 64))]);
    assert!(!outcome.stub_running);
    let messages = &outcome.recorder.messages;
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].starts_with("the flasher stub did not start (")
            && messages[0].contains(reason)
            && messages[0].ends_with("): reading through the ROM loader"),
        "{messages:?}"
    );
}

#[test]
fn a_stub_that_does_not_start_falls_back_to_the_rom_loader() {
    // MEM_END is answered, and the greeting never comes.
    let text = format!("{LOAD}{MEM_END_ANSWER}! timeout\n{}", fallback());
    let outcome = run(&text, classic(), region(0x1000, 64));
    assert_fell_back(&outcome, "OHAI");
    outcome.provider.finish().unwrap();
}

#[test]
fn a_stub_that_the_rom_loader_refuses_falls_back_to_the_rom_loader() {
    let refused = "
> c0 00 05 10 00 00 00 00 00 08 00 00 00 01 00 00 00 00 18 00 00 00 00 38 40 c0
< c0 01 05 04 00 00 00 00 00 01 05 00 00 c0
";
    let text = format!("{refused}{}", fallback());
    let outcome = run(&text, classic(), region(0x1000, 64));
    assert_fell_back(&outcome, "MEM_BEGIN");
    outcome.provider.finish().unwrap();
}

#[test]
fn a_stub_that_does_not_answer_the_attachment_falls_back_to_the_rom_loader() {
    // The stub runs, but it does not answer: the chip is reset, and the ROM loader reads.
    let text = format!(
        "{LOAD}{MEM_END_ANSWER}{GREETING}{}! timeout\n{}",
        host(opcode::SPI_ATTACH, &words(&[0])),
        fallback()
    );
    let outcome = run(&text, classic(), region(0x1000, 64));
    assert_fell_back(&outcome, "SPI_ATTACH");
    outcome.provider.finish().unwrap();
}

#[test]
fn a_port_that_fails_does_not_fall_back() {
    // A disconnection ends the read: no reset, no second try.
    let text = format!("{LOAD}< c0\n! disconnect\n");
    let outcome = run(&text, Setup::default(), region(0x1000, 64));
    assert!(
        matches!(outcome.result, Err(Error::Transport { .. })),
        "{:?}",
        outcome.result
    );
    assert!(outcome.recorder.messages.is_empty());
}

#[test]
fn a_board_without_reset_lines_cannot_leave_the_stub() {
    // The stub cannot restart the chip, and the board has no lines to do it: the reset into the
    // application fails, after a read that succeeded and after one that failed. The ROM loader's
    // soft reset would not reach the stub, so nothing is sent.
    let refused = format!(
        "{}{}",
        host(
            opcode::READ_FLASH,
            &words(&[0x1000, 0x1000, PACKET_SIZE, 1])
        ),
        stub_answer(opcode::READ_FLASH, 0xC4, 0)
    );
    for (read, succeeds) in [(good_command(0x1000, 0x1000), true), (refused, false)] {
        let text = format!("{}{read}", start());
        let (port, mut provider) = replay(Transcript::parse(&text).unwrap());
        {
            let mut backend = EspressifBackend::new(
                port,
                &mut provider,
                Some(ResetSequence::None),
                EspressifOptions::default(),
            )
            .unwrap();
            backend.chip = Some(Chip::Esp32C3);
            backend.flash_size = Some(u64::from(FLASH_SIZE));
            let mut recorder = Recorder::default();
            let mut sink = |_: u64, _: &[u8]| -> Result<(), String> { Ok(()) };
            let read = block_on(backend.read_through_stub(
                &STUB,
                region(0x1000, 0x1000),
                &mut sink,
                &mut recorder,
            ));
            assert_eq!(read.is_ok(), succeeds, "{read:?}");
            assert!(recorder.messages.is_empty(), "{:?}", recorder.messages);
            assert_eq!(
                block_on(backend.reset_to_application()),
                Err(Error::StubStillRuns)
            );
            assert!(backend.stub_running);
        }
        provider.finish().unwrap();
    }
}

#[test]
fn the_reset_of_the_board_ends_the_stub() {
    let text = format!(
        "{}{}! signals dtr=0 rts=1\n! sleep 100\n! signals dtr=0 rts=0\n",
        start(),
        good_command(0x1000, 0x1000)
    );
    let (port, mut provider) = replay(Transcript::parse(&text).unwrap());
    {
        let mut backend = EspressifBackend::new(
            port,
            &mut provider,
            Some(ResetSequence::EspressifClassic),
            EspressifOptions::default(),
        )
        .unwrap();
        backend.chip = Some(Chip::Esp32C3);
        backend.flash_size = Some(u64::from(FLASH_SIZE));
        let mut recorder = Recorder::default();
        let mut sink = |_: u64, _: &[u8]| -> Result<(), String> { Ok(()) };
        block_on(backend.read_through_stub(
            &STUB,
            region(0x1000, 0x1000),
            &mut sink,
            &mut recorder,
        ))
        .unwrap();
        // The lines restart the chip: nothing to tell.
        assert!(recorder.messages.is_empty());
        assert!(backend.stub_running);
        block_on(backend.reset_to_application()).unwrap();
        assert!(!backend.stub_running);
    }
    provider.finish().unwrap();
}

#[test]
fn a_chip_that_runs_the_stub_returns_to_the_rom_loader_before_a_write() {
    let (port, mut provider) = replay(Transcript::parse(connection()).unwrap());
    {
        let options = EspressifOptions {
            baud_rate: Some(115_200),
            connect_attempts: 1,
            ..EspressifOptions::default()
        };
        let mut backend =
            EspressifBackend::new(port, &mut provider, Some(ResetSequence::None), options).unwrap();
        backend.stub_running = true;
        block_on(backend.return_to_rom(&mut Recorder::default())).unwrap();
        assert!(!backend.stub_running);
        assert_eq!(backend.chip(), Some(Chip::Esp32C3));
    }
    provider.finish().unwrap();
}

#[test]
fn a_chip_that_runs_the_rom_loader_stays() {
    let (port, mut provider) = replay(Transcript::parse("").unwrap());
    {
        let mut backend = EspressifBackend::new(
            port,
            &mut provider,
            Some(ResetSequence::None),
            EspressifOptions::default(),
        )
        .unwrap();
        block_on(backend.return_to_rom(&mut Recorder::default())).unwrap();
    }
    provider.finish().unwrap();
}
