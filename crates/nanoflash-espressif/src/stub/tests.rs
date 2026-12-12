use super::{Segment, Stub};
use crate::command::{block, opcode, request, words};
use crate::{BYTE_BUDGET, Chip, EspressifBackend, EspressifOptions, slip};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use nanoflash_backend::error::Error;
use nanoflash_layout::manifest::{Protocol, ResetSequence};
use nanoflash_testing::{ReplayProvider, Transcript, replay};
use pollster::block_on;

pub(super) fn hex(bytes: &[u8]) -> String {
    let parts: Vec<String> = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    parts.join(" ")
}

/// Eight bytes of text and four bytes of data, two of which SLIP escapes.
pub(super) const STUB: Stub<'static> = Stub {
    entry: 0x4038_0004,
    text: Segment {
        address: 0x4038_0000,
        bytes: &[1, 2, 3, 4, 5, 6, 7, 8],
    },
    data: Segment {
        address: 0x3FC8_0000,
        bytes: &[0xC0, 0xDB, 0x11, 0x22],
    },
};

/// The requests and answers that load `STUB`, up to `MEM_END`.
pub(super) const LOAD: &str = "
> c0 00 05 10 00 00 00 00 00 08 00 00 00 01 00 00 00 00 18 00 00 00 00 38 40 c0
< c0 01 05 04 00 00 00 00 00 00 00 00 00 c0
> c0 00 07 18 00 e7 00 00 00 08 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 01 02 03 04 05 06 07 08 c0
< c0 01 07 04 00 00 00 00 00 00 00 00 00 c0
> c0 00 05 10 00 00 00 00 00 04 00 00 00 01 00 00 00 00 18 00 00 00 00 c8 3f c0
< c0 01 05 04 00 00 00 00 00 00 00 00 00 c0
> c0 00 07 14 00 c7 00 00 00 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 db dc db dd 11 22 c0
< c0 01 07 04 00 00 00 00 00 00 00 00 00 c0
> c0 00 06 08 00 00 00 00 00 00 00 00 00 04 00 38 40 c0
";

pub(super) const MEM_END_ANSWER: &str = "< c0 01 06 04 00 00 00 00 00 00 00 00 00 c0\n";
pub(super) const GREETING: &str = "< c0 4f 48 41 49 c0\n";

/// Loads `stub` on a chip that `connect` found, over a replay of `text`.
fn load(text: &str, stub: &Stub<'_>, chip: Option<Chip>) -> (Result<(), Error>, ReplayProvider) {
    let (port, mut provider) = replay(Transcript::parse(text).unwrap());
    let result = {
        let mut backend = EspressifBackend::new(
            port,
            &mut provider,
            Some(ResetSequence::None),
            EspressifOptions::default(),
        )
        .unwrap();
        backend.chip = chip;
        block_on(backend.load_stub(stub))
    };
    (result, provider)
}

#[test]
fn encodes_the_memory_commands() {
    let encoded = |code, data: &[u8]| hex(&slip::encode(&request(code, data, 0)));
    assert_eq!(
        encoded(opcode::MEM_BEGIN, &words(&[0x1938, 2, 0x1800, 0x400A_8000])),
        "c0 00 05 10 00 00 00 00 00 38 19 00 00 02 00 00 00 00 18 00 00 00 80 0a 40 c0"
    );
    assert_eq!(
        encoded(opcode::MEM_END, &words(&[0, 0x400A_902C])),
        "c0 00 06 08 00 00 00 00 00 00 00 00 00 2c 90 0a 40 c0"
    );
}

#[test]
fn loads_and_starts_a_stub() {
    let (result, provider) = load(
        &format!("{LOAD}{MEM_END_ANSWER}{GREETING}"),
        &STUB,
        Some(Chip::Esp32C3),
    );
    result.unwrap();
    provider.finish().unwrap();
}

#[test]
fn the_greeting_counts_without_an_answer_to_mem_end() {
    // The ROM loader can jump to the stub before its answer is out: a broken frame, then the
    // greeting.
    let (result, provider) = load(
        &format!("{LOAD}< c0 01 06 04 c0\n{GREETING}"),
        &STUB,
        Some(Chip::Esp32C3),
    );
    result.unwrap();
    provider.finish().unwrap();
}

#[test]
fn a_stub_without_a_greeting_fails() {
    let (result, provider) = load(
        &format!("{LOAD}{MEM_END_ANSWER}! timeout\n"),
        &STUB,
        Some(Chip::Esp32C3),
    );
    let error = result.unwrap_err();
    assert!(
        matches!(&error, Error::InvalidResponse { command: "MEM_END", message } if message.contains("0x40380004") && message.contains("OHAI")),
        "{error:?}"
    );
    provider.finish().unwrap();
}

#[test]
fn a_silent_chip_after_mem_end_fails() {
    let (result, provider) = load(&format!("{LOAD}! timeout\n"), &STUB, Some(Chip::Esp32C3));
    assert_eq!(
        result.unwrap_err(),
        Error::NoResponse { command: "MEM_END" }
    );
    provider.finish().unwrap();
}

/// The first 0x1000 bytes of a text segment: two blocks of 0x800 bytes, or one of 0x1800.
static LARGE_TEXT: [u8; 0x1000] = [0x5A; 0x1000];

const LARGE_STUB: Stub<'static> = Stub {
    entry: 0x4038_0004,
    text: Segment {
        address: 0x4038_0000,
        bytes: &LARGE_TEXT,
    },
    data: Segment {
        address: 0x3FC8_0000,
        bytes: &[],
    },
};

/// The lines that load `LARGE_STUB` in blocks of `block_size` bytes, and start it, after the line
/// that gives the USB identity of the port (none when empty).
fn blocked_load(identity: &str, block_size: u32) -> String {
    let answer = |code: u8| format!("< c0 01 {code:02x} 04 00 00 00 00 00 00 00 00 00 c0\n");
    let send = |code, data: &[u8], checksum| {
        format!("> {}\n", hex(&slip::encode(&request(code, data, checksum))))
    };
    let blocks = 0x1000_u32.div_ceil(block_size);
    let mut text = String::new();
    if !identity.is_empty() {
        text.push_str(&format!("! identity {identity}\n"));
    }
    text.push_str(&send(
        opcode::MEM_BEGIN,
        &words(&[0x1000, blocks, block_size, 0x4038_0000]),
        0,
    ));
    text.push_str(&answer(opcode::MEM_BEGIN));
    for (sequence, data) in (0_u32..).zip(LARGE_TEXT.chunks(block_size as usize)) {
        let (payload, checksum) = block(data, sequence);
        text.push_str(&send(opcode::MEM_DATA, &payload, checksum));
        text.push_str(&answer(opcode::MEM_DATA));
    }
    text.push_str(&send(opcode::MEM_END, &words(&[0, 0x4038_0004]), 0));
    text.push_str(&answer(opcode::MEM_END));
    text.push_str(GREETING);
    text
}

#[test]
fn usb_otg_takes_small_blocks() {
    // esptool caps the blocks at 0x800 bytes when the port is the USB-OTG device of an ESP32-S2
    // or ESP32-S3, and when the port has no USB identity. The other ports take 0x1800 bytes.
    for (chip, identity, block_size) in [
        (Chip::Esp32S3, "303a:0009", 0x800),
        (Chip::Esp32S3, "", 0x800),
        (Chip::Esp32S2, "303a:0002", 0x800),
        (Chip::Esp32S2, "", 0x800),
        // The USB-Serial-JTAG device of the ESP32-S3, and a UART bridge.
        (Chip::Esp32S3, "303a:1001", 0x1800),
        (Chip::Esp32S3, "10c4:ea60", 0x1800),
        (Chip::Esp32S2, "10c4:ea60", 0x1800),
        // A chip without USB-OTG, with or without an identity.
        (Chip::Esp32C3, "", 0x1800),
        (Chip::Esp32C3, "303a:1001", 0x1800),
    ] {
        let (result, provider) = load(&blocked_load(identity, block_size), &LARGE_STUB, Some(chip));
        result.unwrap_or_else(|error| panic!("{chip:?} {identity}: {error}"));
        provider.finish().unwrap();
    }
}

#[test]
fn refusals_of_the_rom_loader_stop_the_load() {
    // In secure download mode, the ROM loader refuses MEM_BEGIN: nothing reaches the RAM. The
    // port of the ESP32-S3 has no identity here, so the blocks are of 0x800 bytes.
    let refused_begin = "
> c0 00 05 10 00 00 00 00 00 08 00 00 00 01 00 00 00 00 08 00 00 00 00 38 40 c0
< c0 01 05 04 00 00 00 00 00 01 05 00 00 c0
";
    let (result, provider) = load(refused_begin, &STUB, Some(Chip::Esp32S3));
    assert_eq!(
        result.unwrap_err(),
        Error::Rom {
            command: "MEM_BEGIN",
            code: 0x05
        }
    );
    provider.finish().unwrap();

    let refused_end = format!("{LOAD}< c0 01 06 04 00 00 00 00 00 01 06 00 00 c0\n");
    let (result, provider) = load(&refused_end, &STUB, Some(Chip::Esp32C3));
    assert_eq!(
        result.unwrap_err(),
        Error::Rom {
            command: "MEM_END",
            code: 0x06
        }
    );
    provider.finish().unwrap();
}

#[test]
fn a_refused_block_stops_the_load() {
    let refused_data = "
> c0 00 05 10 00 00 00 00 00 08 00 00 00 01 00 00 00 00 18 00 00 00 00 38 40 c0
< c0 01 05 04 00 00 00 00 00 00 00 00 00 c0
> c0 00 07 18 00 e7 00 00 00 08 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 01 02 03 04 05 06 07 08 c0
< c0 01 07 04 00 00 00 00 00 01 07 00 00 c0
";
    let (result, provider) = load(refused_data, &STUB, Some(Chip::Esp32C3));
    assert_eq!(
        result.unwrap_err(),
        Error::Rom {
            command: "MEM_DATA",
            code: 0x07
        }
    );
    provider.finish().unwrap();
}

#[test]
fn a_refused_second_segment_stops_the_load() {
    // The text is in RAM, but the data is refused: the stub does not start.
    let refused_data_segment = "
> c0 00 05 10 00 00 00 00 00 08 00 00 00 01 00 00 00 00 18 00 00 00 00 38 40 c0
< c0 01 05 04 00 00 00 00 00 00 00 00 00 c0
> c0 00 07 18 00 e7 00 00 00 08 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 01 02 03 04 05 06 07 08 c0
< c0 01 07 04 00 00 00 00 00 00 00 00 00 c0
> c0 00 05 10 00 00 00 00 00 04 00 00 00 01 00 00 00 00 18 00 00 00 00 c8 3f c0
< c0 01 05 04 00 00 00 00 00 01 05 00 00 c0
";
    let (result, provider) = load(refused_data_segment, &STUB, Some(Chip::Esp32C3));
    assert_eq!(
        result.unwrap_err(),
        Error::Rom {
            command: "MEM_BEGIN",
            code: 0x05
        }
    );
    provider.finish().unwrap();
}

#[test]
fn the_wait_for_the_greeting_stops_at_the_byte_budget() {
    // After the answer to MEM_END, the chip sends frames that are not the greeting until the
    // byte budget is spent, then the greeting: the wait stops at the budget and never reads it.
    let answer = [0xC0, 0x01, 0x06, 0x04, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xC0];
    let noise = [0xC0, 0x55, 0xC0].repeat(BYTE_BUDGET.div_ceil(3));
    let mut bytes = Vec::from(answer);
    bytes.extend(noise.get(..BYTE_BUDGET - answer.len()).unwrap());
    let mut text = String::from(LOAD);
    for line in bytes.chunks(64) {
        text.push_str(&format!("< {}\n", hex(line)));
    }
    text.push_str(GREETING);
    let (result, provider) = load(&text, &STUB, Some(Chip::Esp32C3));
    let error = result.unwrap_err();
    assert!(
        matches!(&error, Error::InvalidResponse { command: "MEM_END", message } if message.contains("OHAI")),
        "{error:?}"
    );
    let unread = provider.finish().unwrap_err();
    assert!(format!("{unread}").contains("4f 48 41 49"), "{unread}");
}

#[test]
fn segments_are_checked_before_the_first_command() {
    // The data would end after 0xffffffff: not even the text is sent.
    let stub = Stub {
        data: Segment {
            address: 0xFFFF_FFFE,
            bytes: &[0; 4],
        },
        ..STUB
    };
    let (result, provider) = load("", &stub, Some(Chip::Esp32C3));
    assert_eq!(
        result.unwrap_err(),
        Error::OutOfRange {
            what: "end of the flasher stub data at 0xfffffffe".into(),
            value: 0x1_0000_0002,
        }
    );
    provider.finish().unwrap();
}

#[test]
fn an_empty_segment_sends_nothing() {
    let stub = Stub {
        data: Segment {
            address: 0x3FC8_0000,
            bytes: &[],
        },
        ..STUB
    };
    let text = "
> c0 00 05 10 00 00 00 00 00 08 00 00 00 01 00 00 00 00 18 00 00 00 00 38 40 c0
< c0 01 05 04 00 00 00 00 00 00 00 00 00 c0
> c0 00 07 18 00 e7 00 00 00 08 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 01 02 03 04 05 06 07 08 c0
< c0 01 07 04 00 00 00 00 00 00 00 00 00 c0
> c0 00 06 08 00 00 00 00 00 00 00 00 00 04 00 38 40 c0
";
    let (result, provider) = load(&format!("{text}{GREETING}"), &stub, Some(Chip::Esp32C3));
    result.unwrap();
    provider.finish().unwrap();
}

#[test]
fn a_stub_needs_a_connection() {
    let (result, provider) = load("", &STUB, None);
    assert_eq!(
        result.unwrap_err(),
        Error::NotConnected {
            protocol: Protocol::Espressif
        }
    );
    provider.finish().unwrap();
}

#[cfg(feature = "stub")]
mod embedded {
    use crate::stub::embedded::for_chip;
    use crate::{Chip, EspressifBackend, EspressifOptions};
    use nanoflash_layout::manifest::ResetSequence;
    use nanoflash_testing::{Transcript, replay};
    use pollster::block_on;

    struct Silent;

    impl nanoflash_backend::backend::Progress for Silent {
        fn report(&mut self, _event: nanoflash_backend::backend::ProgressEvent) {}
    }

    /// Connects at 115200 baud over a replay of `transcript`, then loads the stub of `chip`.
    fn connect_and_load(transcript: &str, chip: Chip) {
        let (port, mut provider) = replay(Transcript::parse(transcript).unwrap());
        {
            let options = EspressifOptions {
                baud_rate: Some(115_200),
                connect_attempts: 1,
                ..EspressifOptions::default()
            };
            let mut backend =
                EspressifBackend::new(port, &mut provider, Some(ResetSequence::None), options)
                    .unwrap();
            block_on(backend.connect(&mut Silent)).unwrap();
            assert_eq!(backend.chip(), Some(chip));
            let stub = for_chip(chip).unwrap();
            block_on(backend.load_stub(&stub)).unwrap();
        }
        provider.finish().unwrap();
    }

    #[test]
    fn loads_the_esp32_c3_stub_in_qemu() {
        // RISC-V; the text fits in one MEM_DATA block.
        connect_and_load(
            include_str!("../../tests/transcripts/stub-esp32c3-qemu.transcript"),
            Chip::Esp32C3,
        );
    }

    #[test]
    fn loads_the_esp32_stub() {
        // Xtensa; the text takes two MEM_DATA blocks. QEMU runs the ESP32 stub without a
        // greeting, so the transcript ends with a greeting written by hand.
        connect_and_load(
            include_str!("../../tests/transcripts/stub-esp32.transcript"),
            Chip::Esp32,
        );
    }

    #[test]
    fn every_chip_but_the_esp32_p4_has_a_stub() {
        let chips = [
            Chip::Esp32,
            Chip::Esp32S2,
            Chip::Esp32S3,
            Chip::Esp32C2,
            Chip::Esp32C3,
            Chip::Esp32C5,
            Chip::Esp32C6,
            Chip::Esp32H2,
        ];
        for chip in chips {
            let stub = for_chip(chip).unwrap();
            assert!(!stub.text.bytes.is_empty(), "{chip:?}");
            assert!(!stub.data.bytes.is_empty(), "{chip:?}");
            let text_end = stub.text.address as usize + stub.text.bytes.len();
            assert!(
                (stub.text.address..text_end as u32).contains(&stub.entry),
                "{chip:?}: the entry point is outside the text"
            );
        }
        assert_eq!(for_chip(Chip::Esp32P4), None);
    }
}

#[cfg(feature = "stub")]
mod selection {
    use super::*;
    use nanoflash_backend::backend::{Progress, ProgressEvent};

    #[derive(Default)]
    struct Recorder {
        messages: Vec<String>,
    }

    impl Progress for Recorder {
        fn report(&mut self, _: ProgressEvent) {}

        fn message(&mut self, text: &str) {
            self.messages.push(text.into());
        }
    }

    fn stub_to_use(
        chip: Chip,
        secure_boot: bool,
        no_stub: bool,
    ) -> (Option<Stub<'static>>, Vec<String>) {
        let (port, mut provider) = replay(Transcript::parse("").unwrap());
        let options = EspressifOptions {
            no_stub,
            ..EspressifOptions::default()
        };
        let mut backend =
            EspressifBackend::new(port, &mut provider, Some(ResetSequence::None), options).unwrap();
        backend.secure_boot = secure_boot;
        let mut recorder = Recorder::default();
        let stub = backend.stub_to_use(chip, &mut recorder);
        (stub, recorder.messages)
    }

    #[test]
    fn an_esp32_s3_with_secure_boot_reads_through_the_rom_loader() {
        // A bug in the ROM of the ESP32-S3 stops the stub when secure boot is on.
        let (stub, messages) = stub_to_use(Chip::Esp32S3, true, false);
        assert_eq!(stub, None);
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(messages[0].contains("secure boot"), "{messages:?}");
        assert!(messages[0].ends_with("reading through the ROM loader"));
    }

    #[test]
    fn the_other_cases_use_the_stub_or_not_by_the_option_and_the_chip() {
        let (stub, messages) = stub_to_use(Chip::Esp32S3, false, false);
        assert!(stub.is_some() && messages.is_empty());
        // Secure boot only matters on the ESP32-S3.
        let (stub, messages) = stub_to_use(Chip::Esp32C3, true, false);
        assert!(stub.is_some() && messages.is_empty());
        // The option wins, without a message.
        let (stub, messages) = stub_to_use(Chip::Esp32C3, false, true);
        assert!(stub.is_none() && messages.is_empty());
        // A chip without a stub.
        let (stub, messages) = stub_to_use(Chip::Esp32P4, false, false);
        assert!(stub.is_none() && messages.is_empty());
    }
}
