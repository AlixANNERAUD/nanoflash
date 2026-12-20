//! The terminal side of the monitor: the keyboard, the screen and Ctrl-C.
//!
//! In line mode, a thread reads lines of standard input. In raw mode with a terminal on standard
//! input, the console reads the keys with `crossterm` and sends each key as a terminal encodes
//! it. In raw mode without a terminal on standard input (a pipe or a file), a thread reads the
//! bytes and the console sends them unchanged: no line split, no change of line endings and no
//! quit byte. Ctrl-C quits in line mode and in raw mode with a terminal: in raw mode as a key,
//! and, in every mode, as a signal (`SIGINT`, `SIGTERM` and `SIGHUP`).

use super::end::EndConditions;
use super::{Console, Input};
use crate::output::Failure;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use std::io::{BufRead, ErrorKind, IsTerminal, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::Duration;

/// The longest line the console sends at once. A longer line is cut into pieces of this size.
const MAXIMUM_LINE: u64 = 65536;
/// How many chunks of standard input (lines, or blocks of bytes in raw mode) wait for the device.
/// The reader thread waits when the queue is full.
const QUEUE_LENGTH: usize = 256;
/// The size of the block that the reader thread of raw mode reads at once.
const BLOCK_SIZE: usize = 4096;
/// The most bytes of one input that joins several ready chunks. A single chunk is at most this
/// size: a longer line is cut at `MAXIMUM_LINE`, which has the same value.
const JOINED_LIMIT: u64 = MAXIMUM_LINE;

/// The bytes a terminal sends for `key`, or `None` for a key without bytes and for a key
/// release. The encodings are those of xterm.
pub fn key_bytes(key: KeyEvent) -> Option<Vec<u8>> {
    if key.kind == KeyEventKind::Release {
        return None;
    }
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let mut bytes = match key.code {
        KeyCode::Char(character) if control => vec![control_byte(character)?],
        KeyCode::Char(character) => {
            let mut buffer = [0u8; 4];
            character.encode_utf8(&mut buffer).as_bytes().to_vec()
        }
        KeyCode::Enter => b"\r".to_vec(),
        KeyCode::Backspace => vec![0x7f],
        KeyCode::Tab => b"\t".to_vec(),
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Esc => vec![0x1b],
        KeyCode::Up => b"\x1b[A".to_vec(),
        KeyCode::Down => b"\x1b[B".to_vec(),
        KeyCode::Right => b"\x1b[C".to_vec(),
        KeyCode::Left => b"\x1b[D".to_vec(),
        KeyCode::Home => b"\x1b[H".to_vec(),
        KeyCode::End => b"\x1b[F".to_vec(),
        KeyCode::Insert => b"\x1b[2~".to_vec(),
        KeyCode::Delete => b"\x1b[3~".to_vec(),
        KeyCode::PageUp => b"\x1b[5~".to_vec(),
        KeyCode::PageDown => b"\x1b[6~".to_vec(),
        _ => return None,
    };
    // A terminal sends the escape character before a key typed with Alt.
    if alt {
        bytes.insert(0, 0x1b);
    }
    Some(bytes)
}

/// The control character of `character` typed with Ctrl: `a` to `z` give `0x01` to `0x1a`.
fn control_byte(character: char) -> Option<u8> {
    match character {
        'a'..='z' => Some(character as u8 - b'a' + 1),
        'A'..='Z' => Some(character as u8 - b'A' + 1),
        ' ' | '@' => Some(0x00),
        '[' => Some(0x1b),
        '\\' => Some(0x1c),
        ']' => Some(0x1d),
        '^' => Some(0x1e),
        '_' => Some(0x1f),
        _ => None,
    }
}

/// Whether `key` is Ctrl-C.
pub(crate) fn is_quit(key: KeyEvent) -> bool {
    key.kind != KeyEventKind::Release
        && key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('c' | 'C'))
}

/// What the reader thread tells the console.
#[derive(Default)]
struct Shared {
    /// Chunks sent to the console and not taken yet.
    queued: AtomicUsize,
    /// The reader thread sent its last chunk.
    done: AtomicBool,
}

/// The chunks of standard input that the reader thread read: lines in line mode, blocks of bytes
/// in raw mode without a terminal.
struct QueuedInput {
    receiver: Receiver<Vec<u8>>,
    shared: Arc<Shared>,
    /// A chunk that `take_ready` took and did not send, because the input would pass
    /// `JOINED_LIMIT` with it. It comes first in the next input.
    held: Option<Vec<u8>>,
}

impl QueuedInput {
    /// The chunks that are ready, joined, as long as the input stays at `JOINED_LIMIT` bytes or
    /// less. A chunk that would pass the limit waits for the next call, so one input is never
    /// larger than one chunk or the limit. One call takes every ready chunk, so that input in small
    /// writes does not wait one pass of the monitor for each chunk.
    fn take_ready(&mut self) -> Vec<u8> {
        let mut bytes = self.held.take().unwrap_or_default();
        // `try_recv` fails when the queue is empty or the reader thread is gone.
        while let Ok(chunk) = self.receiver.try_recv() {
            self.shared.queued.fetch_sub(1, Ordering::SeqCst);
            let joined = (bytes.len() as u64).saturating_add(chunk.len() as u64);
            if !bytes.is_empty() && joined > JOINED_LIMIT {
                self.held = Some(chunk);
                break;
            }
            bytes.extend_from_slice(&chunk);
        }
        bytes
    }

    /// The reader thread sent everything and the console took and sent everything.
    fn closed(&self) -> bool {
        self.held.is_none()
            && self.shared.done.load(Ordering::SeqCst)
            && self.shared.queued.load(Ordering::SeqCst) == 0
    }
}

/// Reads the next line of `source` with `\n` at its end, whatever its line ending was. A line
/// longer than `MAXIMUM_LINE` is cut into pieces. Returns `None` at the end of the input and when
/// the read fails.
pub(crate) fn next_line(source: &mut impl BufRead) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    let count = match source
        .by_ref()
        .take(MAXIMUM_LINE)
        .read_until(b'\n', &mut line)
    {
        Ok(0) | Err(_) => return None,
        Ok(count) => count,
    };
    if line.ends_with(b"\n") {
        line.pop();
        if line.ends_with(b"\r") {
            line.pop();
        }
        line.push(b'\n');
    } else if (count as u64) < MAXIMUM_LINE || source.fill_buf().is_ok_and(<[u8]>::is_empty) {
        // The last line of the input has no line ending. A line of exactly the maximum
        // length is the last one only when nothing follows it.
        line.push(b'\n');
    }
    Some(line)
}

/// Reads lines of `source` and sends each with `\n` at its end, whatever its line ending was.
fn read_lines(
    mut source: impl BufRead,
    sender: &std::sync::mpsc::SyncSender<Vec<u8>>,
    shared: &Shared,
) {
    while let Some(line) = next_line(&mut source) {
        shared.queued.fetch_add(1, Ordering::SeqCst);
        if sender.send(line).is_err() {
            break;
        }
    }
    shared.done.store(true, Ordering::SeqCst);
}

/// Reads blocks of `source` and sends each unchanged, until the end of the input. A read error
/// ends the input like the end of the file.
fn read_bytes(
    mut source: impl Read,
    sender: &std::sync::mpsc::SyncSender<Vec<u8>>,
    shared: &Shared,
) {
    let mut block = [0u8; BLOCK_SIZE];
    loop {
        match source.read(&mut block) {
            Ok(0) => break,
            Ok(count) => {
                shared.queued.fetch_add(1, Ordering::SeqCst);
                if sender.send(block[..count].to_vec()).is_err() {
                    break;
                }
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    shared.done.store(true, Ordering::SeqCst);
}

/// The terminal: standard input, standard output and standard error.
pub struct TerminalConsole {
    /// The terminal is in raw mode: standard input is a terminal and the user asked for `--raw`.
    raw: bool,
    /// A line feed of the output goes to the beginning of the next line: a terminal in raw mode
    /// does not do it.
    translate: bool,
    /// The last byte written was a carriage return.
    after_carriage_return: bool,
    /// A signal asked to stop.
    quit: Arc<AtomicBool>,
    /// Standard output is closed.
    broken_pipe: bool,
    /// The chunks of standard input; `None` when the terminal is in raw mode.
    queue: Option<QueuedInput>,
    /// The console reads no input: a script of `--expect` owns the port.
    scripted: bool,
}

impl TerminalConsole {
    /// Takes the keyboard. With `raw` and a terminal on standard input, the terminal is put in
    /// raw mode until the console is dropped. Otherwise a thread reads standard input: lines
    /// without `raw`, and blocks of bytes that the console sends unchanged with `raw`.
    pub fn new(raw: bool) -> Result<TerminalConsole, Failure> {
        Self::open(raw, false)
    }

    /// The console of a run: a console for the script when the end conditions have one, else the
    /// keyboard, with `raw` input if the user asked for it.
    pub fn for_run(raw: bool, end: &EndConditions) -> Result<TerminalConsole, Failure> {
        if end.script.is_some() {
            Self::scripted()
        } else {
            Self::new(raw)
        }
    }

    /// A console for a script of `--expect`: the script owns the port, so the keyboard and
    /// standard input send nothing and no thread reads standard input. A signal still stops the
    /// run.
    pub fn scripted() -> Result<TerminalConsole, Failure> {
        Self::open(false, true)
    }

    fn open(raw: bool, scripted: bool) -> Result<TerminalConsole, Failure> {
        let terminal = !scripted && raw && std::io::stdin().is_terminal();
        let quit = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&quit);
        ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst))
            .map_err(|error| Failure::Input(format!("cannot handle Ctrl-C: {error}")))?;
        let queue = if terminal {
            enable_raw_mode().map_err(|error| {
                Failure::Input(format!("cannot put the terminal in raw mode: {error}"))
            })?;
            None
        } else if scripted {
            None
        } else {
            let (sender, receiver) = sync_channel(QUEUE_LENGTH);
            let shared = Arc::new(Shared::default());
            let reader = Arc::clone(&shared);
            std::thread::spawn(move || {
                if raw {
                    read_bytes(std::io::stdin().lock(), &sender, &reader);
                } else {
                    read_lines(std::io::stdin().lock(), &sender, &reader);
                }
            });
            Some(QueuedInput {
                receiver,
                shared,
                held: None,
            })
        };
        Ok(TerminalConsole {
            raw: terminal,
            translate: terminal && std::io::stdout().is_terminal(),
            after_carriage_return: false,
            quit,
            broken_pipe: false,
            queue,
            scripted,
        })
    }

    /// The keys that are ready, as bytes, or `Input::Quit` for Ctrl-C.
    fn keys(&mut self) -> Input {
        let mut bytes = Vec::new();
        loop {
            match event::poll(Duration::ZERO) {
                Ok(true) => {}
                Ok(false) => break,
                Err(_) => return Input::Quit,
            }
            match event::read() {
                Ok(Event::Key(key)) => {
                    if is_quit(key) {
                        return Input::Quit;
                    }
                    bytes.extend(key_bytes(key).unwrap_or_default());
                }
                Ok(_) => {}
                Err(_) => return Input::Quit,
            }
        }
        if bytes.is_empty() {
            Input::Nothing
        } else {
            Input::Send(bytes)
        }
    }
}

/// `bytes` with a carriage return before each line feed that has none, as a terminal in
/// cooked mode shows it. `after_carriage_return` tells whether the byte before `bytes` was a
/// carriage return and is updated.
pub(crate) fn add_carriage_returns(bytes: &[u8], after_carriage_return: &mut bool) -> Vec<u8> {
    let mut shown = Vec::with_capacity(bytes.len());
    for &byte in bytes {
        if byte == b'\n' && !*after_carriage_return {
            shown.push(b'\r');
        }
        shown.push(byte);
        *after_carriage_return = byte == b'\r';
    }
    shown
}

impl Console for TerminalConsole {
    fn input(&mut self) -> Input {
        if self.broken_pipe || self.quit.load(Ordering::SeqCst) {
            return Input::Quit;
        }
        if self.scripted {
            return Input::Nothing;
        }
        match &mut self.queue {
            None => self.keys(),
            Some(input) => {
                let bytes = input.take_ready();
                if bytes.is_empty() {
                    Input::Nothing
                } else {
                    Input::Send(bytes)
                }
            }
        }
    }

    fn input_closed(&self) -> bool {
        if self.scripted {
            return true;
        }
        match &self.queue {
            // A terminal never ends.
            None => false,
            // The thread sent everything and the console took everything.
            Some(input) => input.closed(),
        }
    }

    fn output(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        if self.broken_pipe {
            return Ok(());
        }
        let shown;
        let bytes = if self.translate {
            shown = add_carriage_returns(bytes, &mut self.after_carriage_return);
            &shown
        } else {
            bytes
        };
        let mut output = std::io::stdout().lock();
        match output.write_all(bytes).and_then(|()| output.flush()) {
            Err(error) if error.kind() == ErrorKind::BrokenPipe => {
                self.broken_pipe = true;
                Ok(())
            }
            other => other,
        }
    }

    fn note(&mut self, text: &str) {
        let ending = if self.raw { "\r\n" } else { "\n" };
        let mut error = std::io::stderr().lock();
        let _ = error.write_all(format!("{text}{ending}").as_bytes());
    }
}

impl Drop for TerminalConsole {
    fn drop(&mut self) {
        if self.raw {
            let _ = disable_raw_mode();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn keys_are_encoded_as_a_terminal_does() {
        assert_eq!(key_bytes(press(KeyCode::Char('a'))), Some(b"a".to_vec()));
        assert_eq!(
            key_bytes(press(KeyCode::Char('é'))),
            Some("é".as_bytes().to_vec())
        );
        assert_eq!(
            key_bytes(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL)),
            Some(vec![1])
        );
        assert_eq!(key_bytes(press(KeyCode::Enter)), Some(b"\r".to_vec()));
        assert_eq!(key_bytes(press(KeyCode::Up)), Some(b"\x1b[A".to_vec()));
        assert_eq!(key_bytes(press(KeyCode::Delete)), Some(b"\x1b[3~".to_vec()));
        let mut release = press(KeyCode::Char('a'));
        release.kind = KeyEventKind::Release;
        assert_eq!(key_bytes(release), None);
    }

    #[test]
    fn lines_end_with_a_line_feed() {
        let (sender, receiver) = sync_channel(8);
        let shared = Shared::default();
        read_lines(&b"a\r\nb\n\nlast"[..], &sender, &shared);
        drop(sender);
        let lines: Vec<Vec<u8>> = receiver.iter().collect();
        assert_eq!(lines, [&b"a\n"[..], b"b\n", b"\n", b"last\n"]);
        assert_eq!(shared.queued.load(Ordering::SeqCst), 4);
        assert!(shared.done.load(Ordering::SeqCst));
    }

    #[test]
    fn bytes_are_sent_unchanged() {
        let (sender, receiver) = sync_channel(8);
        let shared = Shared::default();
        // A carriage return and line feed, a lone line feed, 0x03, and bytes that are not text.
        let input = b"a\r\nb\n\x03c\x00\xff";
        read_bytes(&input[..], &sender, &shared);
        drop(sender);
        let blocks: Vec<Vec<u8>> = receiver.iter().collect();
        assert_eq!(blocks.concat(), input);
        assert_eq!(shared.queued.load(Ordering::SeqCst), blocks.len());
        assert!(shared.done.load(Ordering::SeqCst));
    }

    #[test]
    fn an_empty_input_closes_the_byte_input() {
        let (sender, receiver) = sync_channel(8);
        let shared = Shared::default();
        read_bytes(&b""[..], &sender, &shared);
        drop(sender);
        assert_eq!(receiver.iter().count(), 0);
        assert_eq!(shared.queued.load(Ordering::SeqCst), 0);
        assert!(shared.done.load(Ordering::SeqCst));
    }

    #[test]
    fn bytes_are_cut_into_blocks() {
        let (sender, receiver) = sync_channel(8);
        let shared = Shared::default();
        let input = vec![b'x'; BLOCK_SIZE * 2 + 5];
        read_bytes(&input[..], &sender, &shared);
        drop(sender);
        let blocks: Vec<Vec<u8>> = receiver.iter().collect();
        assert!(blocks.iter().all(|block| block.len() <= BLOCK_SIZE));
        assert_eq!(blocks.concat(), input);
    }

    /// A source that fails after it gave some bytes, and one that is interrupted once.
    struct Flaky {
        steps: Vec<std::io::Result<Vec<u8>>>,
    }

    impl Read for Flaky {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            if self.steps.is_empty() {
                return Ok(0);
            }
            match self.steps.remove(0) {
                Ok(bytes) => {
                    buffer[..bytes.len()].copy_from_slice(&bytes);
                    Ok(bytes.len())
                }
                Err(error) => Err(error),
            }
        }
    }

    #[test]
    fn a_read_error_ends_the_byte_input_and_an_interruption_does_not() {
        let (sender, receiver) = sync_channel(8);
        let shared = Shared::default();
        let source = Flaky {
            steps: vec![
                Ok(b"one".to_vec()),
                Err(ErrorKind::Interrupted.into()),
                Ok(b"two".to_vec()),
                Err(ErrorKind::BrokenPipe.into()),
                Ok(b"never".to_vec()),
            ],
        };
        read_bytes(source, &sender, &shared);
        drop(sender);
        let blocks: Vec<Vec<u8>> = receiver.iter().collect();
        assert_eq!(blocks, [&b"one"[..], b"two"]);
        assert!(shared.done.load(Ordering::SeqCst));
    }

    #[test]
    fn the_ready_chunks_are_taken_together_up_to_the_limit() {
        let (sender, receiver) = sync_channel(QUEUE_LENGTH);
        let shared = Arc::new(Shared::default());
        let send = |chunk: Vec<u8>| {
            shared.queued.fetch_add(1, Ordering::SeqCst);
            sender.send(chunk).unwrap();
        };
        let limit = usize::try_from(JOINED_LIMIT).unwrap();
        for _ in 0..limit / BLOCK_SIZE + 2 {
            send(vec![b'a'; BLOCK_SIZE]);
        }
        // Two chunks that do not fit together, then a chunk of the largest size.
        send(vec![b'b'; 40 * 1024]);
        send(vec![b'c'; 40 * 1024]);
        send(vec![b'd'; limit]);
        shared.done.store(true, Ordering::SeqCst);
        let mut input = QueuedInput {
            receiver,
            shared: Arc::clone(&shared),
            held: None,
        };
        assert_eq!(input.take_ready(), vec![b'a'; limit]);
        let mut second = vec![b'a'; BLOCK_SIZE * 2];
        second.extend(vec![b'b'; 40 * 1024]);
        assert_eq!(input.take_ready(), second);
        assert_eq!(input.take_ready(), vec![b'c'; 40 * 1024]);
        assert!(!input.closed());
        assert_eq!(input.take_ready(), vec![b'd'; limit]);
        assert!(input.take_ready().is_empty());
        assert!(input.closed());
    }

    #[test]
    fn the_byte_reader_waits_when_the_queue_is_full() {
        let (sender, receiver) = sync_channel(1);
        let shared = Arc::new(Shared::default());
        let reader = Arc::clone(&shared);
        let input = vec![b'x'; BLOCK_SIZE * 3];
        let thread = std::thread::spawn(move || read_bytes(&input[..], &sender, &reader));
        // The queue holds one block, so the reader cannot finish before the console takes some.
        std::thread::sleep(Duration::from_millis(100));
        assert!(!shared.done.load(Ordering::SeqCst));
        let received: usize = receiver.iter().map(|block| block.len()).sum();
        thread.join().unwrap();
        assert_eq!(received, BLOCK_SIZE * 3);
        assert!(shared.done.load(Ordering::SeqCst));
    }

    #[test]
    fn a_long_line_is_cut() {
        let (sender, receiver) = sync_channel(8);
        let shared = Shared::default();
        let mut input = vec![b'x'; MAXIMUM_LINE as usize + 3];
        input.push(b'\n');
        read_lines(&input[..], &sender, &shared);
        drop(sender);
        let lines: Vec<Vec<u8>> = receiver.iter().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].len(), MAXIMUM_LINE as usize);
        assert_eq!(lines[1], b"xxx\n");
    }

    #[test]
    fn a_last_line_of_the_maximum_length_ends_with_a_line_feed() {
        let (sender, receiver) = sync_channel(8);
        let shared = Shared::default();
        let input = vec![b'x'; MAXIMUM_LINE as usize];
        read_lines(&input[..], &sender, &shared);
        drop(sender);
        let lines: Vec<Vec<u8>> = receiver.iter().collect();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].len(), MAXIMUM_LINE as usize + 1);
        assert_eq!(lines[0].last(), Some(&b'\n'));
    }

    #[test]
    fn a_line_that_is_cut_exactly_at_the_maximum_continues() {
        let (sender, receiver) = sync_channel(8);
        let shared = Shared::default();
        let mut input = vec![b'x'; MAXIMUM_LINE as usize];
        input.extend_from_slice(b"yy\n");
        read_lines(&input[..], &sender, &shared);
        drop(sender);
        let lines: Vec<Vec<u8>> = receiver.iter().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].len(), MAXIMUM_LINE as usize);
        assert_eq!(lines[1], b"yy\n");
    }

    #[test]
    fn line_feeds_get_a_carriage_return_on_a_raw_terminal() {
        let mut after = false;
        assert_eq!(add_carriage_returns(b"a\nb\r", &mut after), b"a\r\nb\r");
        assert!(after);
        // A line feed that follows a carriage return of the previous chunk gets none.
        assert_eq!(add_carriage_returns(b"\nc\n", &mut after), b"\nc\r\n");
        assert!(!after);
    }
}
