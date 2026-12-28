use super::*;
use alloc::rc::Rc;
use alloc::string::ToString;
use core::cell::Cell;
use nanoflash_backend::backend::ProgressEvent;
use nanoflash_backend::error::ErrorClass;
use nanoflash_layout::manifest::ResetStep;
use nanoflash_layout::transport::{Signals, TransportError, UsbIdentity};
use nanoflash_testing::{
    Stm32SerialConfiguration, Stm32SerialFault, Stm32SerialPort, Stm32SerialSimulator, Transcript,
    replay,
};
use pollster::block_on;

/// Keeps the messages of a backend.
#[derive(Default)]
struct Messages(Vec<String>);

impl Progress for Messages {
    fn report(&mut self, _event: ProgressEvent) {}
    fn message(&mut self, text: &str) {
        self.0.push(text.into());
    }
}

fn backend(
    simulator: &Stm32SerialSimulator,
    reset: Option<ResetSequence>,
) -> Stm32SerialBackend<Stm32SerialPort> {
    Stm32SerialBackend::new(simulator.port(), reset, Stm32SerialOptions::default()).unwrap()
}

fn connect(configuration: Stm32SerialConfiguration) -> (Result<ChipInformation, Error>, String) {
    let simulator = Stm32SerialSimulator::new(configuration);
    let mut messages = Messages::default();
    let result = block_on(backend(&simulator, None).connect(&mut messages));
    (result, messages.0.join("\n"))
}

#[test]
fn connect_tells_the_chip_and_the_size_of_its_flash() {
    let (chip, messages) = connect(Stm32SerialConfiguration::stm32f103());
    let chip = chip.unwrap();
    assert_eq!(
        (chip.chip.as_str(), chip.flash_size),
        ("stm32f103", Some(128 * 1024))
    );
    assert_eq!((chip.writable_from, chip.writable_to), (None, None));
    assert!(messages.contains("0x410") && messages.contains("stm32f101, stm32f102, stm32f103"));

    let (chip, messages) = connect(Stm32SerialConfiguration::stm32f411());
    let chip = chip.unwrap();
    assert_eq!(
        (chip.chip.as_str(), chip.flash_size),
        ("stm32f411", Some(512 * 1024))
    );
    assert_eq!(messages, "");
}

#[test]
fn connect_works_again_when_the_bootloader_waits_for_a_command() {
    let simulator = Stm32SerialSimulator::new(Stm32SerialConfiguration::stm32f103());
    for _ in 0..3 {
        let mut backend = backend(&simulator, None);
        assert!(block_on(backend.connect(&mut ())).is_ok());
        assert_eq!(backend.chip().unwrap().identifier, 0x410);
    }
}

#[test]
fn a_custom_reset_starts_the_bootloader() {
    let simulator =
        Stm32SerialSimulator::new(Stm32SerialConfiguration::stm32f103().with_reset_lines());
    let error = block_on(backend(&simulator, None).connect(&mut ())).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device);
    let text = error.to_string();
    assert!(
        text.contains("115200 baud") && text.contains("BOOT0 to 1"),
        "{text}"
    );

    let step = |dtr| ResetStep {
        dtr,
        rts: true,
        wait: Duration::from_millis(100),
    };
    let steps = ResetSequence::Custom(alloc::vec![step(true), step(false)]);
    block_on(backend(&simulator, Some(steps)).connect(&mut ())).unwrap();

    // Steps that do not start the bootloader.
    let steps = ResetSequence::Custom(alloc::vec![step(true)]);
    let error = block_on(backend(&simulator, Some(steps)).connect(&mut ())).unwrap_err();
    assert!(error.to_string().contains("\"custom\""), "{error}");
}

#[test]
fn the_other_resets_do_not_apply() {
    let simulator = Stm32SerialSimulator::new(Stm32SerialConfiguration::stm32f103());
    let made = Stm32SerialBackend::new(
        simulator.port(),
        Some(ResetSequence::Touch1200),
        Stm32SerialOptions::default(),
    );
    assert!(matches!(made.err(), Some(Error::UnsupportedReset { .. })));
}

#[test]
fn the_baud_rate_is_the_one_asked_for() {
    let simulator = Stm32SerialSimulator::new(Stm32SerialConfiguration::stm32f103());
    let options = Stm32SerialOptions {
        baud_rate: Some(57_600),
    };
    let mut slow = Stm32SerialBackend::new(simulator.port(), None, options).unwrap();
    block_on(slow.connect(&mut ())).unwrap();
    // The bootloader keeps the first rate until the next reset.
    assert!(block_on(backend(&simulator, None).connect(&mut ())).is_err());
    simulator.enter_bootloader();
    assert!(block_on(backend(&simulator, None).connect(&mut ())).is_ok());
}

#[test]
fn a_read_protected_chip_is_identified() {
    let (chip, messages) = connect(Stm32SerialConfiguration::stm32f411().with_read_protection());
    let chip = chip.unwrap();
    assert_eq!((chip.chip.as_str(), chip.flash_size), ("stm32f411", None));
    assert!(messages.contains("read protection"), "{messages}");
}

#[test]
fn a_flash_size_that_cannot_be_read_is_unknown() {
    let (chip, messages) = connect(
        Stm32SerialConfiguration::stm32f411().with_fault(Stm32SerialFault::FlashSizeUnreadable),
    );
    assert_eq!(chip.unwrap().flash_size, None);
    assert!(messages.contains("size of the flash"), "{messages}");
    // 128 KiB, the size of the simulated chip, is more than the 32 KiB of low density.
    let (chip, _) = connect(Stm32SerialConfiguration::stm32f103().with_device_identifier(0x412));
    assert_eq!(chip.unwrap().flash_size, None);
}

#[test]
fn an_unknown_chip_is_named_by_its_identifier() {
    let (chip, _) = connect(Stm32SerialConfiguration::stm32f411().with_device_identifier(0x419));
    let error = chip.unwrap_err();
    assert!(matches!(error, Error::UnknownChip { .. }));
    assert!(error.to_string().contains("0x419"), "{error}");
}

#[test]
fn a_bootloader_that_stops_or_refuses_is_an_error_of_the_device() {
    for (fault, expected) in [
        (Stm32SerialFault::Refuse(0x02), "refused the device ID"),
        (
            Stm32SerialFault::SilentAfter {
                command: 0x02,
                after: 0,
            },
            "stopped to answer during the device ID",
        ),
        (
            Stm32SerialFault::Refuse(0x00),
            "no STM32 bootloader answered",
        ),
    ] {
        let (chip, _) = connect(Stm32SerialConfiguration::stm32f103().with_fault(fault));
        let error = chip.unwrap_err();
        assert_eq!(error.class(), ErrorClass::Device);
        assert!(error.to_string().contains(expected), "{error}");
    }
}

/// Connects to a port that plays `lines` after the settings of the port and a quiet line.
fn connect_to(lines: &str) -> Error {
    let text = alloc::format!("! baud 115200\n! parity even\n! timeout\n{lines}");
    let (port, _provider) = replay(Transcript::parse(&text).unwrap());
    let mut backend = Stm32SerialBackend::new(port, None, Stm32SerialOptions::default()).unwrap();
    block_on(backend.connect(&mut ())).unwrap_err()
}

#[test]
fn an_application_that_answers_is_not_a_bootloader() {
    // An application that sends back what it gets, then one whose text looks like an answer.
    let echo = "> 7f\n< 7f\n! timeout\n".repeat(3);
    let error = connect_to(&echo);
    assert!(
        error.to_string().contains("no STM32 bootloader answered"),
        "{error}"
    );
    let text = "> 7f\n< 79\n> 00 ff\n< \"y\" 02 \"abc\"\n! timeout\n! timeout\n".repeat(3);
    let text = text.trim_end().strip_suffix("! timeout").unwrap();
    let error = connect_to(text);
    assert!(
        error.to_string().contains("no STM32 bootloader answered"),
        "{error}"
    );
}

/// A port whose device sends a byte at each read, without end, and the number of these reads.
struct Endless(Rc<Cell<usize>>);

impl SerialPort for Endless {
    async fn read(&mut self, buffer: &mut [u8], _: Duration) -> Result<usize, TransportError> {
        self.0.set(self.0.get() + 1);
        assert!(self.0.get() < 1000, "the backend reads without end");
        buffer[0] = b'.';
        Ok(1)
    }
    async fn write(&mut self, _: &[u8]) -> Result<(), TransportError> {
        Ok(())
    }
    async fn set_baud_rate(&mut self, _: u32) -> Result<(), TransportError> {
        Ok(())
    }
    async fn set_parity(&mut self, _: Parity) -> Result<(), TransportError> {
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

#[test]
fn an_application_that_prints_without_end_does_not_hold_up_the_connection() {
    let reads = Rc::new(Cell::new(0));
    let port = Endless(Rc::clone(&reads));
    let mut backend = Stm32SerialBackend::new(port, None, Stm32SerialOptions::default()).unwrap();
    let error = block_on(backend.connect(&mut ())).unwrap_err();
    assert!(
        error.to_string().contains("no STM32 bootloader answered"),
        "{error}"
    );
    // For each attempt, the reads that wait for a quiet line, then the answer to `7f`.
    assert_eq!(
        reads.get(),
        usize::from(ATTEMPTS) * (usize::from(DRAIN_READS) + 1)
    );
}

#[test]
fn a_bootloader_without_the_commands_is_refused() {
    let error = connect_to("> 7f\n< 79\n> 00 ff\n< 79 04 31 00 01 02 11 79\n");
    assert!(error.to_string().contains("needs 11, 21, 31"), "{error}");
}

#[test]
fn a_garbled_answer_names_the_operation() {
    let commands = "> 7f\n< 79\n> 00 ff\n< 79 05 31 02 11 21 31 44 79\n> 02 fd\n";
    let error = connect_to(&alloc::format!("{commands}< 55\n"));
    let text = error.to_string();
    assert!(text.contains("0x55 during the device ID"), "{text}");
    let error = connect_to(&alloc::format!("{commands}< 79 02 04 31 00\n"));
    assert!(error.to_string().contains("[02, 04, 31, 00]"), "{error}");
}
