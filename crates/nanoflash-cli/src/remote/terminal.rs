//! The keys of the terminal, for `nanoflash run --remote --raw`.
//!
//! The command puts the terminal in raw mode when the run exists, and a thread reads the keys.
//! The thread sends the bytes of the keys that came together to the forwarder of the input, as
//! the local console of `nanoflash monitor --raw` encodes them. It reads the keys for as long as
//! the command runs, even when the forwarding has stopped, because a raw terminal sends Ctrl-C as
//! a key and not as a signal. Ctrl-C does what a signal does: it calls the handler of a signal,
//! which cancels the run and ends the command with the exit code 6.
//!
//! The command restores the terminal on every way out (see `Restore` and `restore`).

use super::Shared;
use super::input::Gathered;
use crate::monitor::console::{is_quit, key_bytes};
use crossterm::event::{self, Event, KeyEvent};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use std::io::{self, IsTerminal};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

/// What the thread of the keys calls for Ctrl-C: the handler of a signal.
pub type Quit = Arc<dyn Fn() + Send + Sync>;

/// How long the thread waits for a key before it looks at whether the command has finished.
const KEY_WAIT: Duration = Duration::from_millis(100);

/// Puts the terminal back in the mode that it had before `start`. It does nothing when the
/// terminal is not in raw mode, so every way out of the command can call it.
pub fn restore() {
    let _ = disable_raw_mode();
}

/// Restores the terminal when it is dropped: at the end of the command, after a failure and
/// while a panic unwinds. The handler of a signal ends the process without a drop, and calls
/// `restore` itself.
pub struct Restore;

impl Drop for Restore {
    fn drop(&mut self) {
        restore();
    }
}

/// Adds the bytes of `key` to `bytes`. Returns whether `key` is Ctrl-C, which adds nothing.
fn gather(key: KeyEvent, bytes: &mut Vec<u8>) -> bool {
    if is_quit(key) {
        return true;
    }
    bytes.extend(key_bytes(key).unwrap_or_default());
    false
}

/// Puts the terminal in raw mode and starts the thread that reads the keys. Returns the source
/// of the input: each piece holds the keys that came together, and the pieces that wait are one
/// request. `quit` is what Ctrl-C calls; without it, Ctrl-C ends the thread.
///
/// The text of an error says why raw mode did not start. Raw mode has not started then, and the
/// terminal is as it was.
pub fn start(shared: &Arc<Shared>, quit: Option<Quit>) -> Result<Gathered, String> {
    enable_raw_mode().map_err(|error| format!("cannot put the terminal in raw mode: {error}"))?;
    shared
        .raw_output
        .store(io::stdout().is_terminal(), Ordering::SeqCst);
    shared
        .raw_error
        .store(io::stderr().is_terminal(), Ordering::SeqCst);
    let (sender, receiver) = channel();
    let thread_shared = Arc::clone(shared);
    let started = std::thread::Builder::new()
        .name("keys".to_string())
        .spawn(move || read_keys(&sender, &thread_shared, quit.as_deref()));
    if let Err(error) = started {
        restore();
        shared.raw_output.store(false, Ordering::SeqCst);
        shared.raw_error.store(false, Ordering::SeqCst);
        return Err(format!("cannot start the thread of the keys: {error}"));
    }
    Ok(Gathered(receiver))
}

/// Reads the keys until the command has finished, Ctrl-C, or an error of the terminal. All the
/// keys that are ready go in one piece. A forwarder that has stopped leaves the pieces without a
/// reader: the thread goes on, so that Ctrl-C still works.
fn read_keys(sender: &Sender<Vec<u8>>, shared: &Shared, quit: Option<&(dyn Fn() + Send + Sync)>) {
    loop {
        if shared.ended.load(Ordering::SeqCst) {
            return;
        }
        match event::poll(KEY_WAIT) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(_) => return,
        }
        let mut bytes = Vec::new();
        loop {
            match event::read() {
                Ok(Event::Key(key)) => {
                    if gather(key, &mut bytes) {
                        // The keys before Ctrl-C are not sent: the run is cancelled.
                        if let Some(quit) = quit {
                            quit();
                        }
                        return;
                    }
                }
                Ok(_) => {}
                Err(_) => return,
            }
            if !matches!(event::poll(Duration::ZERO), Ok(true)) {
                break;
            }
        }
        if !bytes.is_empty() {
            let _ = sender.send(bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};

    fn press(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn the_keys_become_the_bytes_of_the_local_console() {
        let mut bytes = Vec::new();
        for key in [
            press(KeyCode::Char('a'), KeyModifiers::NONE),
            press(KeyCode::Enter, KeyModifiers::NONE),
            press(KeyCode::Char('d'), KeyModifiers::CONTROL),
            press(KeyCode::Up, KeyModifiers::NONE),
            press(KeyCode::Char('x'), KeyModifiers::ALT),
        ] {
            assert!(!gather(key, &mut bytes));
        }
        assert_eq!(bytes, b"a\r\x04\x1b[A\x1bx");
    }

    #[test]
    fn a_release_and_a_key_without_bytes_add_nothing() {
        let mut bytes = Vec::new();
        let mut release = press(KeyCode::Char('a'), KeyModifiers::NONE);
        release.kind = KeyEventKind::Release;
        assert!(!gather(release, &mut bytes));
        assert!(!gather(
            press(KeyCode::F(5), KeyModifiers::NONE),
            &mut bytes
        ));
        assert!(bytes.is_empty());
    }

    #[test]
    fn ctrl_c_is_a_quit_and_not_the_byte_0x03() {
        for letter in ['c', 'C'] {
            let mut bytes = Vec::new();
            assert!(gather(
                press(KeyCode::Char(letter), KeyModifiers::CONTROL),
                &mut bytes
            ));
            assert!(bytes.is_empty());
        }
        // Another Ctrl key is a byte, and a plain `c` is a letter.
        let mut bytes = Vec::new();
        assert!(!gather(
            press(KeyCode::Char('c'), KeyModifiers::NONE),
            &mut bytes
        ));
        assert_eq!(bytes, b"c");
    }
}
