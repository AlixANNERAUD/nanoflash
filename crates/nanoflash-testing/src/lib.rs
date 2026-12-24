//! Transcripts of a serial session and of a USB session, to replay against a backend and to record
//! from a real one, a UF2 drive in memory (feature `uf2`), a USB DFU device in memory (feature
//! `dfu`), a PICOBOOT device in memory (feature `picoboot`), a FLIP v1 device in memory (feature
//! `flip`) and a device that sends text at chosen times on a virtual clock (feature `session`).

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

#[cfg(feature = "dfu")]
mod dfu;
#[cfg(feature = "flip")]
mod flip;
#[cfg(feature = "picoboot")]
mod picoboot;
mod record;
mod replay;
#[cfg(feature = "session")]
mod timed;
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
#[cfg(feature = "flip")]
pub use flip::{
    FlipConfiguration, FlipDevice, FlipFault, FlipOperation, FlipProvider, FlipSimulator,
    FlipTarget,
};
#[cfg(feature = "picoboot")]
pub use picoboot::{
    PicobootConfiguration, PicobootDevice, PicobootFault, PicobootOperation, PicobootProvider,
    PicobootSimulator,
};
pub use record::{RecordingPort, RecordingProvider, record};
pub use replay::{ReplayPort, ReplayProvider, replay};
#[cfg(feature = "session")]
pub use timed::{TimedPort, VirtualClock};
pub use transcript::{Entry, Event, HostToken, OpenFailure, Transcript, TranscriptError};
pub use usb_record::{UsbRecordingDevice, UsbRecordingProvider, record_usb};
pub use usb_replay::{UsbReplayDevice, UsbReplayProvider, replay_usb};
pub use usb_transcript::{UsbEntry, UsbEvent, UsbTranscript};
#[cfg(feature = "uf2")]
pub use volume::{FakeVolume, FakeVolumeProvider};
