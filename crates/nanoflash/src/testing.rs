//! Transcripts of a serial session, to replay against a backend and to record from a real one.

#[doc(inline)]
pub use nanoflash_testing::*;

#[cfg(feature = "flash")]
pub use nanoflash_flash::MemorySource;
