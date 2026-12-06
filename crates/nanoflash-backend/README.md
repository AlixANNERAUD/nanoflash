# nanoflash-backend

The backend interface of [nanoflash](https://github.com/AlixANNERAUD/nanoflash): the `Backend`
trait, its progress events and options, the errors of connecting to a board and writing it, and
the 1200-baud touch that the SAM-BA and AVR109 backends share.

This crate is a part of nanoflash. Do not depend on it directly: use the crate
[`nanoflash`](https://crates.io/crates/nanoflash) with the feature `flash`, which re-exports its
modules as `nanoflash::backend` and `nanoflash::error`. The
[guide](https://alixanneraud.github.io/nanoflash/) documents the library.

Licence: MIT OR Apache-2.0.
