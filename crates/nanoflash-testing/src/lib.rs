//! Transcripts of a serial session and of a USB session, to replay against a backend and to record
//! from a real one, a UF2 drive in memory (feature `uf2`) and a USB DFU device in memory (feature
//! `dfu`).

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

#[cfg(feature = "dfu")]
mod dfu;
mod record;
mod replay;
mod transcript;
mod usb_record;
mod usb_replay;
mod usb_transcript;
#[cfg(feature = "uf2")]
mod volume;

#[cfg(feature = "dfu")]
pub use dfu::{
    AlternateSetting, DfuConfiguration, DfuSimulator, Fault, MemoryMap, Operation, PageRun,
    SimulatedDevice, SimulatedProvider, Target,
};
pub use record::{RecordingPort, RecordingProvider, record};
pub use replay::{ReplayPort, ReplayProvider, replay};
pub use transcript::{Entry, Event, HostToken, OpenFailure, Transcript, TranscriptError};
pub use usb_record::{UsbRecordingDevice, UsbRecordingProvider, record_usb};
pub use usb_replay::{UsbReplayDevice, UsbReplayProvider, replay_usb};
pub use usb_transcript::{UsbEntry, UsbEvent, UsbTranscript};
#[cfg(feature = "uf2")]
pub use volume::{FakeVolume, FakeVolumeProvider};
