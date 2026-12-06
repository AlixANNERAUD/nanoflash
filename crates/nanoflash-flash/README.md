# nanoflash-flash

The flash orchestration of [nanoflash](https://github.com/AlixANNERAUD/nanoflash): choosing the
board a device is, preparing and checking its images (binary, Intel HEX and ELF), then
connecting, erasing, writing, verifying and resetting through the backend of its protocol.

This crate is a part of nanoflash. Do not depend on it directly: use the crate
[`nanoflash`](https://crates.io/crates/nanoflash) with the feature `flash`, which re-exports its
modules as `nanoflash::flash` and `nanoflash::backend`. The
[guide](https://alixanneraud.github.io/nanoflash/) documents the library.

Licence: MIT OR Apache-2.0.
