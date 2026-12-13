# nanoflash-dfu

The USB DFU backend: DFU 1.1 and DfuSe, the extension of STMicroelectronics that the system
bootloader of the STM32 chips speaks. It writes flash with USB control transfers, over the traits
`UsbDevice` and `UsbProvider` of `nanoflash-layout`.

This crate is a part of [nanoflash](https://github.com/AlixANNERAUD/nanoflash). Do not depend on
it directly: use the crate [`nanoflash`](https://crates.io/crates/nanoflash) with the feature
`dfu`, which re-exports this crate as `nanoflash::dfu`. The
[guide](https://alixanneraud.github.io/nanoflash/) documents the library.

Licence: MIT OR Apache-2.0.
