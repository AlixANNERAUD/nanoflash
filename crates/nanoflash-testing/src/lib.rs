//! Transcripts of a serial session and of a USB session, to replay against a backend and to record
//! from a real one, and a UF2 drive in memory (feature `uf2`).

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod record;
mod replay;
mod transcript;
mod usb_record;
mod usb_replay;
mod usb_transcript;
#[cfg(feature = "uf2")]
mod volume;

pub use record::{RecordingPort, RecordingProvider, record};
pub use replay::{ReplayPort, ReplayProvider, replay};
pub use transcript::{Entry, Event, HostToken, OpenFailure, Transcript, TranscriptError};
pub use usb_record::{UsbRecordingDevice, UsbRecordingProvider, record_usb};
pub use usb_replay::{UsbReplayDevice, UsbReplayProvider, replay_usb};
pub use usb_transcript::{UsbEntry, UsbEvent, UsbTranscript};
#[cfg(feature = "uf2")]
pub use volume::{FakeVolume, FakeVolumeProvider};
