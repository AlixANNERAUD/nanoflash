//! A fake `ep0` for the tests.

use std::collections::VecDeque;
use std::io;
use std::time::Duration;

use crate::function::{Endpoint0, Event, Setup};

/// What the fake `ep0` was asked to do.
#[derive(Debug, PartialEq, Eq)]
pub enum Call {
    Write(Vec<u8>),
    Read(usize),
    Stall,
}

/// An `ep0` that gives scripted events, and the data of the requests that write. When no event is
/// left, it gives the event `Unbind`.
#[derive(Default)]
pub struct Fake {
    pub events: VecDeque<Vec<Event>>,
    pub data: VecDeque<Vec<u8>>,
    pub calls: Vec<Call>,
    /// How long a wait for events takes.
    pub delay: Duration,
}

impl Endpoint0 for Fake {
    fn read_events(&mut self) -> io::Result<Vec<Event>> {
        std::thread::sleep(self.delay);
        Ok(self
            .events
            .pop_front()
            .unwrap_or_else(|| vec![Event::Unbind]))
    }

    fn read_data(&mut self, length: usize) -> io::Result<Vec<u8>> {
        self.calls.push(Call::Read(length));
        Ok(self.data.pop_front().unwrap_or_default())
    }

    fn write_data(&mut self, data: &[u8]) -> io::Result<()> {
        self.calls.push(Call::Write(data.to_vec()));
        Ok(())
    }

    fn stall(&mut self, _setup: &Setup) -> io::Result<()> {
        self.calls.push(Call::Stall);
        Ok(())
    }
}
