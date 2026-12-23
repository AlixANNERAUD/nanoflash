//! Scripted serial sessions: send text to a device, wait for a regular expression with a time
//! limit, and answer a prompt only when the device has been quiet for a set time.
//!
//! A [`Session`] owns a [`SerialPort`](nanoflash_layout::transport::SerialPort) and a
//! [`Clock`](nanoflash_layout::transport::Clock). The library has no clock of its own, because
//! [`SerialPort::read`](nanoflash_layout::transport::SerialPort::read) bounds only one read: a
//! device that sends text that does not match would keep a loop of reads running for ever. The
//! host, the browser and the tests give the clock.
//!
//! [`Receiver`] is the part of a session that does no input or output: the bounded buffer of
//! received text and the rules of a match. The command `nanoflash run --expect` uses it inside
//! the loop of the monitor.
//!
//! This crate is a part of nanoflash. Use it through the crate `nanoflash` with the feature
//! `session`, which re-exports it as `nanoflash::session`.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod error;
mod pattern;
mod receiver;
mod session;

pub use error::Error;
pub use pattern::{Match, Pattern};
pub use receiver::{
    DEFAULT_BUFFER_LIMIT, EXCERPT_LIMIT, MAXIMUM_BUFFER_LIMIT, MINIMUM_BUFFER_LIMIT, Receiver,
};
pub use session::{Session, SessionOptions};

#[cfg(test)]
extern crate std;
