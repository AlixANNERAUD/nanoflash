//! Transcripts of a serial session, to replay against a backend and to record from a real one, and
//! a UF2 drive in memory (feature `uf2`).

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod record;
mod replay;
mod transcript;
#[cfg(feature = "uf2")]
mod volume;

pub use record::{RecordingPort, RecordingProvider, record};
pub use replay::{ReplayPort, ReplayProvider, replay};
pub use transcript::{Entry, Event, HostToken, OpenFailure, Transcript, TranscriptError};
#[cfg(feature = "uf2")]
pub use volume::{FakeVolume, FakeVolumeProvider};
