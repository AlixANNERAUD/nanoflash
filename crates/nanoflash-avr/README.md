# nanoflash-avr

The AVR backend: the STK500v1 (Optiboot, ATmegaBOOT), STK500v2 (the wiring bootloader of the Mega 2560) and AVR109 (Caterina) bootloaders of Arduino's boards.

This crate is a part of [nanoflash](https://github.com/AlixANNERAUD/nanoflash). Do not depend on
it directly: use the crate [`nanoflash`](https://crates.io/crates/nanoflash) with the feature
`avr`, which re-exports this crate as `nanoflash::avr`. The
[guide](https://alixanneraud.github.io/nanoflash/) documents the library.

Licence: MIT OR Apache-2.0.
