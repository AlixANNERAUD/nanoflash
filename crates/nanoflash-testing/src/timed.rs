//! A device that sends text at chosen times, on a clock that moves only when the host waits.
//!
//! The transcripts of [`replay`](crate::replay) have no time: an event comes after the event
//! before it. A script with time limits and quiet times needs to tell when the device sends, so
//! a [`TimedPort`] holds a list of events, each at a time of a [`VirtualClock`]. The clock moves
//! only when the host waits (a read with no data, or a sleep) or when a test moves it. The tests
//! are fast and do not depend on the speed of the machine.

use alloc::vec::Vec;
use core::cell::Cell;
use nanoflash_layout::transport::{
    Clock, Duration, Parity, SerialPort, Signals, TransportError, UsbIdentity,
};

use alloc::rc::Rc;

/// A clock that tests move. Clones share the same time.
#[derive(Debug, Clone, Default)]
pub struct VirtualClock {
    now: Rc<Cell<Duration>>,
}

impl VirtualClock {
    /// A clock at time zero.
    pub fn new() -> VirtualClock {
        VirtualClock::default()
    }

    /// Moves the time forward by `duration`.
    pub fn advance(&self, duration: Duration) {
        self.now.set(self.now.get().saturating_add(duration));
    }
}

impl Clock for VirtualClock {
    fn now(&self) -> Duration {
        self.now.get()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Event {
    /// The device sends these bytes.
    Send(Vec<u8>),
    /// The device leaves.
    Leave,
}

/// A reply that the device sends after the host wrote a trigger.
#[derive(Debug)]
struct Reply {
    trigger: Vec<u8>,
    delay: Duration,
    bytes: Vec<u8>,
}

/// A serial port whose device acts on a [`VirtualClock`].
///
/// A read waits on the virtual clock: it returns at once when the device has bytes that are due,
/// else it moves the clock to the next event when that is within the time limit of the read, else
/// it moves the clock by the whole limit and returns no data. A write takes no time and is
/// recorded with the time. A sleep moves the clock.
#[derive(Debug)]
pub struct TimedPort {
    clock: VirtualClock,
    /// The events of the device, ordered by time.
    events: Vec<(Duration, Event)>,
    replies: Vec<Reply>,
    written: Vec<(Duration, Vec<u8>)>,
    /// The bytes written since the last trigger fired.
    recent: Vec<u8>,
}

impl TimedPort {
    /// A device that sends nothing yet, on `clock`.
    pub fn new(clock: VirtualClock) -> TimedPort {
        TimedPort {
            clock,
            events: Vec::new(),
            replies: Vec::new(),
            written: Vec::new(),
            recent: Vec::new(),
        }
    }

    fn schedule(&mut self, at: Duration, event: Event) {
        // After the events at the same time or before: they keep their order.
        let position = self.events.partition_point(|(time, _)| *time <= at);
        self.events.insert(position, (at, event));
    }

    /// The device sends `bytes` at `at`, a time of the clock. A time in the past is due at once.
    pub fn send_at(mut self, at: Duration, bytes: &[u8]) -> TimedPort {
        self.schedule(at, Event::Send(bytes.to_vec()));
        self
    }

    /// The device leaves at `at`: the first read at or after that time fails with
    /// `Disconnected`.
    pub fn leave_at(mut self, at: Duration) -> TimedPort {
        self.schedule(at, Event::Leave);
        self
    }

    /// When the host has written `trigger` (the bytes may come in several writes), the device
    /// sends `reply` after `delay`. Each reply is sent once, in the order of the calls.
    pub fn reply_to(mut self, trigger: &[u8], delay: Duration, reply: &[u8]) -> TimedPort {
        self.replies.push(Reply {
            trigger: trigger.to_vec(),
            delay,
            bytes: reply.to_vec(),
        });
        self
    }

    /// What the host wrote, each write with the time of the clock.
    pub fn written(&self) -> &[(Duration, Vec<u8>)] {
        &self.written
    }

    /// All the bytes that the host wrote, joined.
    pub fn written_bytes(&self) -> Vec<u8> {
        self.written
            .iter()
            .flat_map(|(_, bytes)| bytes.iter().copied())
            .collect()
    }

    fn deliver(&mut self, buffer: &mut [u8]) -> Result<usize, TransportError> {
        let Some((_, event)) = self.events.first_mut() else {
            return Ok(0);
        };
        match event {
            Event::Leave => Err(TransportError::Disconnected),
            Event::Send(bytes) => {
                let count = bytes.len().min(buffer.len());
                let taken: Vec<u8> = bytes.drain(..count).collect();
                if let Some(destination) = buffer.get_mut(..count) {
                    destination.copy_from_slice(&taken);
                }
                if bytes.is_empty() {
                    self.events.remove(0);
                }
                Ok(count)
            }
        }
    }
}

impl SerialPort for TimedPort {
    async fn read(
        &mut self,
        buffer: &mut [u8],
        timeout: Duration,
    ) -> Result<usize, TransportError> {
        let now = self.clock.now();
        let next = self.events.first().map(|(time, _)| *time);
        match next {
            Some(time) if time <= now => self.deliver(buffer),
            Some(time) if time.saturating_sub(now) <= timeout => {
                self.clock.advance(time.saturating_sub(now));
                self.deliver(buffer)
            }
            _ => {
                self.clock.advance(timeout);
                Ok(0)
            }
        }
    }

    async fn write(&mut self, data: &[u8]) -> Result<(), TransportError> {
        let now = self.clock.now();
        self.written.push((now, data.to_vec()));
        self.recent.extend_from_slice(data);
        // A trigger fires once. The bytes before its end are used up.
        while let Some(reply) = self.replies.first() {
            let Some(position) = self
                .recent
                .windows(reply.trigger.len().max(1))
                .position(|window| window == reply.trigger.as_slice())
            else {
                break;
            };
            let end = position.saturating_add(reply.trigger.len());
            self.recent.drain(..end.min(self.recent.len()));
            let reply = self.replies.remove(0);
            self.schedule(now.saturating_add(reply.delay), Event::Send(reply.bytes));
        }
        Ok(())
    }

    async fn set_baud_rate(&mut self, _baud_rate: u32) -> Result<(), TransportError> {
        Ok(())
    }

    async fn set_parity(&mut self, _parity: Parity) -> Result<(), TransportError> {
        Ok(())
    }

    async fn set_signals(&mut self, _signals: Signals) -> Result<(), TransportError> {
        Ok(())
    }

    async fn sleep(&mut self, duration: Duration) {
        self.clock.advance(duration);
    }

    fn identity(&self) -> Option<UsbIdentity> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pollster::block_on;

    fn ms(count: u64) -> Duration {
        Duration::from_millis(count)
    }

    #[test]
    fn a_read_moves_the_clock_to_the_next_event_when_it_is_within_the_limit() {
        let clock = VirtualClock::new();
        let mut port = TimedPort::new(clock.clone()).send_at(ms(100), b"abc");
        let mut buffer = [0u8; 2];
        // The limit ends before the event: no data, and the whole limit passed.
        assert_eq!(block_on(port.read(&mut buffer, ms(60))).unwrap(), 0);
        assert_eq!(clock.now(), ms(60));
        // The event is within the limit: the clock stops at the event.
        assert_eq!(block_on(port.read(&mut buffer, ms(60))).unwrap(), 2);
        assert_eq!(clock.now(), ms(100));
        // The rest of the event is due at once.
        assert_eq!(block_on(port.read(&mut buffer, ms(60))).unwrap(), 1);
        assert_eq!(clock.now(), ms(100));
        assert_eq!(&buffer[..1], b"c");
    }

    #[test]
    fn a_device_that_left_fails_every_read_from_its_time() {
        let clock = VirtualClock::new();
        let mut port = TimedPort::new(clock.clone()).leave_at(ms(10));
        let mut buffer = [0u8; 2];
        assert!(matches!(
            block_on(port.read(&mut buffer, ms(50))),
            Err(TransportError::Disconnected)
        ));
        assert_eq!(clock.now(), ms(10));
    }

    #[test]
    fn a_reply_is_sent_once_after_its_trigger_even_in_several_writes() {
        let clock = VirtualClock::new();
        let mut port = TimedPort::new(clock.clone()).reply_to(b"root\r", ms(20), b"Password: ");
        block_on(async {
            port.write(b"ro").await.unwrap();
            port.write(b"ot\r").await.unwrap();
            port.write(b"root\r").await.unwrap();
        });
        let mut buffer = [0u8; 16];
        assert_eq!(block_on(port.read(&mut buffer, ms(100))).unwrap(), 10);
        assert_eq!(clock.now(), ms(20));
        assert_eq!(block_on(port.read(&mut buffer, ms(100))).unwrap(), 0);
        assert_eq!(port.written().len(), 3);
    }

    #[test]
    fn a_sleep_moves_the_clock() {
        let clock = VirtualClock::new();
        let mut port = TimedPort::new(clock.clone());
        block_on(port.sleep(ms(7)));
        assert_eq!(clock.now(), ms(7));
    }
}
