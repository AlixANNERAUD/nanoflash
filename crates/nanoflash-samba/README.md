# nanoflash-samba

The SAM-BA backend: Arduino's SAM-BA bootloaders of the Nano 33 BLE (nRF52840) and of the SAMD21 boards, over an ASCII monitor protocol.

This crate is a part of [nanoflash](https://github.com/AlixANNERAUD/nanoflash). Do not depend on
it directly: use the crate [`nanoflash`](https://crates.io/crates/nanoflash) with the feature
`samba`, which re-exports this crate as `nanoflash::samba`. The
[guide](https://alixanneraud.github.io/nanoflash/) documents the library.

Licence: MIT OR Apache-2.0.
