# nanoflash-testing

Transcripts of a serial session and of a USB session, to replay against a backend and to record
from a real one, a UF2 drive in memory (feature `uf2`), a FLIP v1 device in memory (feature `flip`)
and the serial bootloader of an STM32 in memory (feature `stm32-serial`).

This crate is a part of [nanoflash](https://github.com/AlixANNERAUD/nanoflash). Do not depend on
it directly: use the crate [`nanoflash`](https://crates.io/crates/nanoflash) with the feature
`testing`, which re-exports this crate as `nanoflash::testing`. The
[guide](https://alixanneraud.github.io/nanoflash/) documents the library.

Licence: MIT OR Apache-2.0.
