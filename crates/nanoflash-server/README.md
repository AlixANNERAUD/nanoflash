# nanoflash-server

A hardware test server for [nanoflash](https://github.com/AlixANNERAUD/nanoflash). It runs on the
machine the boards are plugged into. It takes a firmware image over HTTP, runs it on one board
with `nanoflash run`, and streams the output and the result back. The client is
`nanoflash run --remote`.

The guide tells how to configure and run it:
[Run a hardware test server](https://alixanneraud.github.io/nanoflash/how-to/run-a-hardware-test-server.html).

The crate is not published to crates.io. Build it from the repository:

```sh
cargo install --locked --path crates/nanoflash-server
```

Licence: MIT OR Apache-2.0.
