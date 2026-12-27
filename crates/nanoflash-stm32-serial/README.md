# nanoflash-stm32-serial

The backend for the serial bootloader in the ROM of an STM32 (AN3155 of STMicroelectronics), over
the trait `SerialPort` of `nanoflash-layout`. It knows the STM32F1 and most of the STM32F4.

This crate is a part of [nanoflash](https://github.com/AlixANNERAUD/nanoflash). Do not depend on
it directly: use the crate [`nanoflash`](https://crates.io/crates/nanoflash) with the feature
`stm32-serial`, which re-exports this crate as `nanoflash::stm32_serial`. The
[guide](https://alixanneraud.github.io/nanoflash/) documents the library.

Licence: MIT OR Apache-2.0.
