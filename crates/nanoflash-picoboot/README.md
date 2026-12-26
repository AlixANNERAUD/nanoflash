# nanoflash-picoboot

The PICOBOOT backend: the USB interface of the boot ROM of the RP2040 and of the RP2350 in BOOTSEL
mode. It erases, writes and reads flash with commands on two bulk endpoints, over the trait
`UsbDevice` of `nanoflash-layout`.

This crate is a part of [nanoflash](https://github.com/AlixANNERAUD/nanoflash). Do not depend on
it directly: use the crate [`nanoflash`](https://crates.io/crates/nanoflash) with the feature
`picoboot`, which re-exports this crate as `nanoflash::picoboot`. The
[guide](https://alixanneraud.github.io/nanoflash/) documents the library.

Licence: MIT OR Apache-2.0.
