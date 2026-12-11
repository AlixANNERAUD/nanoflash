//! The keys of the terminal, for `nanoflash run --remote --raw`.
//!
//! The command puts the terminal in raw mode when the run exists, and a thread reads the keys.
//! The thread sends the bytes of the keys that came together to the forwarder of the input, as
//! the local console of `nanoflash monitor --raw` encodes them. It reads the keys until the command
//! ends, even when the forwarding has stopped, because a raw terminal sends Ctrl-C as a key and not
//! as a signal. After an error of the terminal, it restores the terminal and stops: Ctrl-C is then
//! a signal again. Ctrl-C does what a signal does: it calls the handler of a signal, which cancels
//! the run. The exit code is 6 when an end condition is set, else 0.
//!
//! The command restores the terminal on every way out (see `Restore` and `restore`).

use super::input::Gathered;
use super::{Shared, locked};
use crate::monitor::console::{is_quit, key_bytes};
use crossterm::event::{self, Event, KeyEvent};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use std::io::{self, IsTerminal};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// What the thread of the keys calls for Ctrl-C: the handler of a signal.
pub type Quit = Arc<dyn Fn() + Send + Sync>;

/// How long the thread waits for a key before it looks at whether the command has finished.
const KEY_WAIT: Duration = Duration::from_millis(100);

/// Whether `start` has put the terminal in raw mode and nothing has restored it since. The lock
/// is held while the mode changes, so a second `restore` waits until the first has restored the
/// terminal. No other lock is taken while this one is held.
static RAW: Mutex<bool> = Mutex::new(false);

/// Puts the terminal back in the mode that it had before `start`. It does nothing unless `start`
/// has put the terminal in raw mode, so every way out of the command can call it. The flag `RAW`
/// is needed because `disable_raw_mode` of crossterm changes the console mode on Windows even
/// when raw mode is off.
pub fn restore() {
    restore_with(&RAW, &|| {
        let _ = disable_raw_mode();
    });
}

/// Calls `disable` when `raw` is true, then makes `raw` false, with the lock held for both.
fn restore_with(raw: &Mutex<bool>, disable: &(dyn Fn() + Sync)) {
    let mut raw = raw.lock().unwrap_or_else(PoisonError::into_inner);
    if *raw {
        disable();
        *raw = false;
    }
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
    {
        // The lock is held from the change of the mode to the flags, so a `restore` that comes
        // between them waits and then restores the terminal.
        let mut raw = RAW.lock().unwrap_or_else(PoisonError::into_inner);
        enable_raw_mode()
            .map_err(|error| format!("cannot put the terminal in raw mode: {error}"))?;
        *raw = true;
        shared
            .raw_output
            .store(io::stdout().is_terminal(), Ordering::SeqCst);
        shared
            .raw_error
            .store(io::stderr().is_terminal(), Ordering::SeqCst);
    }
    let (sender, receiver) = channel();
    let thread_shared = Arc::clone(shared);
    let started = std::thread::Builder::new()
        .name("keys".to_string())
        .spawn(move || {
            read_keys(
                &sender,
                &thread_shared,
                quit.as_deref(),
                &mut |timeout| event::poll(timeout),
                &mut event::read,
                &restore,
            );
        });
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
///
/// `poll` and `read` are the functions of the terminal that wait for a key and read it. After an
/// error of the terminal, no thread reads the keys any more, and a raw terminal sends Ctrl-C as
/// a key and not as a signal. So the thread calls `restore`, and it stops the translation of the
/// output, so that Ctrl-C is a signal again. It does not do this at the end of the command or
/// after Ctrl-C: the command restores the terminal itself then.
fn read_keys(
    sender: &Sender<Vec<u8>>,
    shared: &Shared,
    quit: Option<&(dyn Fn() + Send + Sync)>,
    poll: &mut dyn FnMut(Duration) -> io::Result<bool>,
    read: &mut dyn FnMut() -> io::Result<Event>,
    restore: &dyn Fn(),
) {
    let failed = || {
        // The terminal is restored before the state lock is taken, because a printer that is
        // blocked in a write holds that lock. A write in between still adds a carriage return
        // before a line feed, which shows correctly on a normal terminal. The lock keeps the
        // translation of a write that has started whole.
        restore();
        let _state = locked(shared);
        shared.raw_output.store(false, Ordering::SeqCst);
        shared.raw_error.store(false, Ordering::SeqCst);
    };
    loop {
        if shared.ended.load(Ordering::SeqCst) {
            return;
        }
        match poll(KEY_WAIT) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(_) => return failed(),
        }
        let mut bytes = Vec::new();
        loop {
            match read() {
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
                Err(_) => return failed(),
            }
            if !matches!(poll(Duration::ZERO), Ok(true)) {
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
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicUsize;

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

    /// What a thread of the keys did in a test.
    struct Outcome {
        /// The pieces that went to the forwarder.
        pieces: Vec<Vec<u8>>,
        /// How many times the thread called `quit`.
        quits: usize,
        /// How many times the thread called `restore`.
        restores: usize,
        /// The events that the thread did not use.
        left: usize,
    }

    /// Runs `read_keys` over a script. A test that needs `poll` to fail gives `poll_fails`. When
    /// the script is empty, `poll` sets `ended`, as the end of the command does.
    fn run(script: Vec<io::Result<Event>>, poll_fails: bool, shared: &Arc<Shared>) -> Outcome {
        let script = std::cell::RefCell::new(VecDeque::from(script));
        let (sender, receiver) = channel();
        let (quits, restores) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let quit = || {
            quits.fetch_add(1, Ordering::SeqCst);
        };
        let restore = || {
            restores.fetch_add(1, Ordering::SeqCst);
        };
        read_keys(
            &sender,
            shared,
            Some(&quit),
            &mut |_| {
                if poll_fails {
                    return Err(io::Error::other("poll"));
                }
                if script.borrow().is_empty() {
                    shared.ended.store(true, Ordering::SeqCst);
                    return Ok(false);
                }
                Ok(true)
            },
            &mut || {
                script
                    .borrow_mut()
                    .pop_front()
                    .unwrap_or_else(|| Err(io::Error::other("empty")))
            },
            &restore,
        );
        drop(sender);
        Outcome {
            pieces: receiver.try_iter().collect(),
            quits: quits.load(Ordering::SeqCst),
            restores: restores.load(Ordering::SeqCst),
            left: script.borrow().len(),
        }
    }

    fn key(letter: char) -> io::Result<Event> {
        Ok(Event::Key(press(KeyCode::Char(letter), KeyModifiers::NONE)))
    }

    fn ctrl_c() -> io::Result<Event> {
        Ok(Event::Key(press(KeyCode::Char('c'), KeyModifiers::CONTROL)))
    }

    /// The state of a raw terminal: both streams are the terminal.
    fn raw_terminal() -> Arc<Shared> {
        let shared = Shared::new();
        shared.raw_output.store(true, Ordering::SeqCst);
        shared.raw_error.store(true, Ordering::SeqCst);
        shared
    }

    #[test]
    fn ctrl_c_calls_quit_once_and_ends_the_thread_without_a_restore() {
        let shared = raw_terminal();
        let outcome = run(vec![key('a'), ctrl_c(), key('b')], false, &shared);
        assert_eq!(outcome.quits, 1);
        // The keys before Ctrl-C and after it are not sent.
        assert!(outcome.pieces.is_empty());
        assert_eq!(outcome.left, 1);
        // The command restores the terminal: the thread leaves the translation as it is.
        assert_eq!(outcome.restores, 0);
        assert!(shared.raw_output.load(Ordering::SeqCst));
        assert!(shared.raw_error.load(Ordering::SeqCst));
    }

    #[test]
    fn the_thread_ends_when_the_command_has_ended_and_reads_nothing() {
        let shared = raw_terminal();
        shared.ended.store(true, Ordering::SeqCst);
        let outcome = run(vec![key('a')], false, &shared);
        assert!(outcome.pieces.is_empty());
        assert_eq!(outcome.left, 1);
        assert_eq!((outcome.quits, outcome.restores), (0, 0));
        assert!(shared.raw_output.load(Ordering::SeqCst));
    }

    #[test]
    fn the_keys_that_come_together_are_one_piece() {
        let shared = raw_terminal();
        let outcome = run(
            vec![
                key('a'),
                Ok(Event::FocusGained),
                key('b'),
                Ok(Event::Key(press(KeyCode::Enter, KeyModifiers::NONE))),
            ],
            false,
            &shared,
        );
        assert_eq!(outcome.pieces, [b"ab\r".to_vec()]);
        assert_eq!((outcome.quits, outcome.restores), (0, 0));
    }

    #[test]
    fn an_error_of_read_restores_the_terminal_and_stops_the_translation() {
        let shared = raw_terminal();
        let outcome = run(
            vec![key('a'), Err(io::Error::other("lost")), key('b')],
            false,
            &shared,
        );
        assert_eq!(outcome.restores, 1);
        assert_eq!(outcome.quits, 0);
        // The key before the error is not sent: the piece was not complete.
        assert!(outcome.pieces.is_empty());
        assert!(!shared.raw_output.load(Ordering::SeqCst));
        assert!(!shared.raw_error.load(Ordering::SeqCst));
    }

    #[test]
    fn an_error_of_poll_restores_the_terminal_and_stops_the_translation() {
        let shared = raw_terminal();
        let outcome = run(vec![key('a')], true, &shared);
        assert_eq!(outcome.restores, 1);
        assert_eq!(outcome.left, 1);
        assert!(!shared.raw_output.load(Ordering::SeqCst));
        assert!(!shared.raw_error.load(Ordering::SeqCst));
    }

    #[test]
    fn restore_does_nothing_unless_start_put_the_terminal_in_raw_mode() {
        let calls = AtomicUsize::new(0);
        let disable = || {
            calls.fetch_add(1, Ordering::SeqCst);
        };
        let raw = Mutex::new(false);
        restore_with(&raw, &disable);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        *raw.lock().unwrap() = true;
        restore_with(&raw, &disable);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(!*raw.lock().unwrap());
        restore_with(&raw, &disable);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_second_restore_waits_until_the_first_has_restored_the_terminal() {
        use std::sync::mpsc::sync_channel;
        let raw = Arc::new(Mutex::new(true));
        let calls = Arc::new(AtomicUsize::new(0));
        let (entered, has_entered) = sync_channel(1);
        let (release, released) = sync_channel::<()>(1);
        let first = {
            let raw = Arc::clone(&raw);
            let calls = Arc::clone(&calls);
            std::thread::spawn(move || {
                let released = Mutex::new(released);
                restore_with(&raw, &|| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    entered.send(()).unwrap();
                    released.lock().unwrap().recv().unwrap();
                });
            })
        };
        has_entered.recv().unwrap();
        let (done, is_done) = sync_channel(1);
        let second = {
            let raw = Arc::clone(&raw);
            let calls = Arc::clone(&calls);
            std::thread::spawn(move || {
                restore_with(&raw, &|| {
                    calls.fetch_add(1, Ordering::SeqCst);
                });
                done.send(()).unwrap();
            })
        };
        // The first restore has not finished, so the second one must wait. On a very slow machine
        // the wait can also pass for a wrong `restore_with`, but it never fails a right one.
        assert!(is_done.recv_timeout(Duration::from_millis(50)).is_err());
        release.send(()).unwrap();
        is_done.recv().unwrap();
        first.join().unwrap();
        second.join().unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(!*raw.lock().unwrap());
    }
}
