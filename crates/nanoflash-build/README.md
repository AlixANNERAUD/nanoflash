# nanoflash-build

The helpers of nanoflash for the `build.rs` of a firmware: the board that
`[package.metadata.nanoflash]` of a `Cargo.toml` names, and the constants and linker scripts of a
layout file.

This crate is a part of [nanoflash](https://github.com/AlixANNERAUD/nanoflash). Do not depend on
it directly: use the crate [`nanoflash`](https://crates.io/crates/nanoflash) with the feature
`build` or `cargo`, which re-exports its modules as `nanoflash::build` and `nanoflash::cargo`.
The [guide](https://alixanneraud.github.io/nanoflash/) documents the library.

Licence: MIT OR Apache-2.0.
