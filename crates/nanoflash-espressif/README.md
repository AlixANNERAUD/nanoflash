# nanoflash-espressif

The Espressif ROM loader backend: reset into download mode, synchronise, detect the chip and its flash, erase, write and verify over SLIP-framed commands.

This crate is a part of [nanoflash](https://github.com/AlixANNERAUD/nanoflash). Do not depend on
it directly: use the crate [`nanoflash`](https://crates.io/crates/nanoflash) with the feature
`espressif`, which re-exports this crate as `nanoflash::espressif`. The
[guide](https://alixanneraud.github.io/nanoflash/) documents the library.

Licence: MIT OR Apache-2.0. The feature `stub` embeds Espressif's flasher stubs (the binaries in
`stub/`), which keep their own MIT notice: see `stub/README.md`.
