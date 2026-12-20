# nanoflash-session

Scripted serial sessions: send text to a device, wait for a regular expression with a time limit,
and answer a prompt only when the device has been quiet for a set time.

This crate is a part of [nanoflash](https://github.com/AlixANNERAUD/nanoflash). Do not depend on
it directly: use the crate [`nanoflash`](https://crates.io/crates/nanoflash) with the feature
`session`, which re-exports this crate as `nanoflash::session`. The
[guide](https://alixanneraud.github.io/nanoflash/) documents the library.

Licence: MIT OR Apache-2.0.
