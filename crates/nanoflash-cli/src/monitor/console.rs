//! The terminal side of the monitor: the keyboard, the screen and Ctrl-C.
//!
//! In line mode, a thread reads lines of standard input. In raw mode, the console reads the keys
//! with `crossterm` and sends each key as a terminal encodes it. Ctrl-C quits in both modes: in
//! raw mode as a key, and, in both modes, as a signal (`SIGINT`, `SIGTERM` and `SIGHUP`).

use super::{Console, Input};
use crate::output::Failure;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use std::io::{BufRead, ErrorKind, IsTerminal, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
use std::time::Duration;

/// The longest line the console sends at once. A longer line is cut into pieces of this size.
const MAXIMUM_LINE: u64 = 65536;
/// How many lines of standard input wait for the device. The reader thread waits when it is full.
const QUEUE_LENGTH: usize = 256;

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

/// Checks that raw mode has a terminal to work on. Call it before anything else is done, so
/// that a mistake is reported before a device is touched.
pub fn require_terminal(raw: bool) -> Result<(), Failure> {
    if raw && !std::io::stdin().is_terminal() {
        return Err(Failure::Input(
            "--raw needs a terminal on standard input".to_string(),
        ));
    }
    Ok(())
}

/// What the reader thread of line mode tells the console.
#[derive(Default)]
struct Shared {
    /// Lines sent to the console and not taken yet.
    queued: AtomicUsize,
    /// The reader thread sent its last line.
    done: AtomicBool,
}

/// The lines of standard input, in line mode.
struct LineInput {
    receiver: Receiver<Vec<u8>>,
    shared: Arc<Shared>,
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

/// The terminal: standard input, standard output and standard error.
pub struct TerminalConsole {
    /// The terminal is in raw mode.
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
    /// The lines of standard input; `None` in raw mode.
    lines: Option<LineInput>,
}

impl TerminalConsole {
    /// Takes the keyboard. In raw mode, standard input must be a terminal: the terminal is put
    /// in raw mode until the console is dropped. In line mode, a thread reads standard input.
    pub fn new(raw: bool) -> Result<TerminalConsole, Failure> {
        require_terminal(raw)?;
        let quit = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&quit);
        ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst))
            .map_err(|error| Failure::Input(format!("cannot handle Ctrl-C: {error}")))?;
        let lines = if raw {
            enable_raw_mode().map_err(|error| {
                Failure::Input(format!("cannot put the terminal in raw mode: {error}"))
            })?;
            None
        } else {
            let (sender, receiver) = sync_channel(QUEUE_LENGTH);
            let shared = Arc::new(Shared::default());
            let reader = Arc::clone(&shared);
            std::thread::spawn(move || {
                read_lines(std::io::stdin().lock(), &sender, &reader);
            });
            Some(LineInput { receiver, shared })
        };
        Ok(TerminalConsole {
            raw,
            translate: raw && std::io::stdout().is_terminal(),
            after_carriage_return: false,
            quit,
            broken_pipe: false,
            lines,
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
        match &self.lines {
            None => self.keys(),
            Some(input) => match input.receiver.try_recv() {
                Ok(line) => {
                    input.shared.queued.fetch_sub(1, Ordering::SeqCst);
                    Input::Send(line)
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => Input::Nothing,
            },
        }
    }

    fn input_closed(&self) -> bool {
        match &self.lines {
            // A terminal never ends.
            None => false,
            // The thread sent everything and the console took everything.
            Some(input) => {
                input.shared.done.load(Ordering::SeqCst)
                    && input.shared.queued.load(Ordering::SeqCst) == 0
            }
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
