# nanoflash-flip

The FLIP v1 backend: the DFU bootloader protocol of Atmel AVR USB bridges such as the ATmega16U2,
over the trait `UsbDevice` of `nanoflash-layout`.

This crate is a part of [nanoflash](https://github.com/AlixANNERAUD/nanoflash). Do not depend on
it directly: use the crate [`nanoflash`](https://crates.io/crates/nanoflash) with the feature
`flip`, which re-exports this crate as `nanoflash::flip`. The
[guide](https://alixanneraud.github.io/nanoflash/) documents the library.

Licence: MIT OR Apache-2.0.
