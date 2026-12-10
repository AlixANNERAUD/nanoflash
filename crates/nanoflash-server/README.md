# nanoflash-server

A hardware test server for [nanoflash](https://github.com/AlixANNERAUD/nanoflash). It runs on the
machine the boards are plugged into. It takes a firmware image over HTTP, runs it on one board
with `nanoflash run`, and keeps the output and the result for the client to read. The client is
`nanoflash run --remote`. The server keeps each run of an image as a resource with its own address. The
[OpenAPI document](https://alixanneraud.github.io/nanoflash/test-server/openapi.json) describes
the interface.

The guide tells how to configure and run it:
[Run a hardware test server](https://alixanneraud.github.io/nanoflash/how-to/run-a-hardware-test-server.html).

The crate is not published to crates.io. Build it from the repository:

```sh
cargo install --locked --path crates/nanoflash-server
```

Licence: MIT OR Apache-2.0.
