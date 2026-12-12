# nanoflash-uf2

The UF2 file format: an encoder and a decoder for the 512-byte blocks of a UF2 file, and the table
of chip families.

This crate is a part of [nanoflash](https://github.com/AlixANNERAUD/nanoflash). Do not depend on
it directly: use the crate [`nanoflash`](https://crates.io/crates/nanoflash) with the feature
`uf2`, which re-exports this crate as `nanoflash::uf2`. The
[guide](https://alixanneraud.github.io/nanoflash/) documents the library.

Licence: MIT OR Apache-2.0.
