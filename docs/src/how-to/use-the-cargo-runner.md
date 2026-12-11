# Flash and monitor with cargo run

`nanoflash run` is a runner for Cargo. It writes the firmware that Cargo built to the board, then
shows what the firmware writes to its serial port, as `nanoflash monitor` does.

## Set up the runner

1. Write a [board manifest](write-a-board-manifest.md) and a [layout](write-a-layout.md). The
   manifest needs no image: the runner supplies the ELF file. The layout needs one partition with
   the role `firmware`.
2. Name the board in the `Cargo.toml` of the firmware:

   ```toml
   # Cargo.toml
   [package.metadata.nanoflash]
   board = "boards/nano33ble.toml"     # the board manifest, relative to this Cargo.toml
   # board-identifier = "arduino-nano-33-ble"   # the board of the manifest, when it has several
   ```

3. Add the runner to `.cargo/config.toml`:

   ```toml
   # .cargo/config.toml
   [target.thumbv7em-none-eabihf]
   runner = "nanoflash run"
   ```

   `runner = "nanoflash run --board boards/nano33ble.toml"` also works, with a path relative to the
   directory of `cargo run`.

## Run

```console
$ cargo run --release
flashed arduino-nano-33-ble (nrf52840, 1 MiB)
  0x10000  application  64 KiB
verified
hello from the sketch
```

Cargo gives the ELF file to the runner. The arguments after `--` in `cargo run -- ...` are options
of `nanoflash run`:

- `-- --no-monitor` only flashes. Use it when the serial port of the application speaks a binary
  protocol, not text: the monitor would show garbage and keep the port open.
- `-- --baud-rate 9600` sets the baud rate of the serial output. `--flash-baud-rate` sets the baud
  rate of flashing, with the exceptions that [Espressif](../reference/supported-boards.md#espressif)
  lists.
- `-- --raw` sends each key as you type it. When standard input is not a terminal, it sends the
  bytes of standard input unchanged.
- `-- --erase-all`, `-- --no-verify`, `-- --port <port>` and `-- --progress <format>` have the
  meaning that they have for `flash` and `monitor`.
- `-- --json` prints the monitor as JSON lines, and the first line is the event `flashed` with the
  report of the flash.
- `-- --until <text>`, `-- --fail-on <text>` and `-- --timeout <duration>` end the run, so that
  `cargo run` passes or fails like a test. See [Run a test on the board](#run-a-test-on-the-board).

When the ELF file has a defmt table, the runner decodes the defmt frames. See [Decode defmt
logs](decode-defmt.md).

## Run a test on the board

A firmware on a serial bootloader has no exit signal, so the end of a run comes from its output and
from a time limit. Give the runner a text that means success, texts that mean failure, and a time
limit:

```console
$ cargo run --release -- --until "all tests passed" --fail-on "panicked" --timeout 60s
...
result: passed, found "all tests passed"
```

Or set the options in the runner:

```toml
# .cargo/config.toml
[target.thumbv7em-none-eabihf]
runner = "nanoflash run --until 'all tests passed' --fail-on panicked --timeout 60s"
```

`cargo run` then exits with 0 when a line contains the `--until` text, with 4 when a line contains
a `--fail-on` text, and with 5 when the limit passes first. Without `--until`, the limit ends the
run and it passes if a device was open all the time: `--fail-on panicked --timeout 10s` is a smoke
run. A firmware that crashes and drops its USB device fails with 2. Ctrl-C, `SIGINT`, `SIGTERM` and
`SIGHUP` give 6 once the flash is done.
Always set `--timeout` in CI: `--until` alone waits for ever on a silent device. The options need
no terminal, so they work in CI. [Command line](../reference/command-line.md#end-conditions)
has the rules and the exit codes.

## Run on a board of a hardware test server

When the board is on another machine, a hardware test server can run the firmware on it. [Run a
hardware test server](run-a-hardware-test-server.md) shows how to set one up. `nanoflash run
--remote` sends the ELF file that Cargo built to the server and prints the output that the server
streams, as if the board were on your desk.

1. Get the address of the server and a token from the person who runs it. Put the token in the
   environment variable `NANOFLASH_TOKEN`. The command has no option for it, because the arguments
   of a command are visible to the other users of the machine.

   ```console
   $ export NANOFLASH_TOKEN=...
   $ nanoflash run --remote https://tests.example.com --list-targets
   nano33ble-1  free
   esp32-s3-1   busy
   ```

2. Add the runner to `.cargo/config.toml`. Write it as a list: Cargo splits a string runner at
   each space and does not read quotes, so an option with a space, such as `--until`, needs the
   list form.

   ```toml
   # .cargo/config.toml
   [target.thumbv7em-none-eabihf]
   runner = [
       "nanoflash", "run",
       "--remote", "https://tests.example.com",
       "--target", "nano33ble-1",
       "--until", "all tests passed",
       "--timeout", "5m",
   ]
   ```

   Cargo adds the image as the last argument. The file does not hold the token: the file is in
   the repository.

3. Run the firmware:

   ```console
   $ cargo run --release
   connected to /dev/ttyACM0
   flashed arduino-nano-33-ble (nrf52840, 1 MiB)
     0x10000  application  64 KiB
   verified
   running 3 tests
   all tests passed
   ```

The command exits with the exit code of the run on the server, so `cargo run` fails when the run
fails. Ctrl-C asks the server to cancel the run: the server kills the command of the run and
recovers the board before the next run. The command also cancels the run when it cannot follow
the output any more, for example when `head` closes the pipe of `cargo run | head`. If the cancel
does not reach the server within 2 seconds, the command says so, and the run ends at its time
limit on the server. With `--until`,
`--fail-on` or `--timeout`, the exit code of Ctrl-C is 6, as on a local run. `cargo run -- --raw`
sends each key that you type to the board on the server, with one HTTP round trip for each burst
of keys. It needs a server of the same version as the command. If the connection
breaks during the run, the command reads the output again from where it stopped. [The reference](../reference/command-line.md#remote-mode) lists the
options, the exit codes and what the command does when the server is busy.

To run in a continuous integration job, store the token as a secret of the job and give it to
the step that runs `cargo run`. For GitHub Actions:

```yaml
- run: cargo run --release
  env:
    NANOFLASH_TOKEN: ${{ secrets.NANOFLASH_TOKEN }}
```

Hardware is a shared resource. When the server queue is full, the command fails with exit code 2.
Add `--queue-wait 10m` to the runner, or pass it after `--` in `cargo run -- --queue-wait 10m`, to
let the command wait for a place.

## Make sure the monitor finds the application

`flash` resets the board into its application, and the monitor opens the `application-devices` of
the board and waits up to 30 s for it. When the board starts in its bootloader and the manifest
lists no `application-devices`, the monitor waits for the bootloader identity, which never comes
back, and fails after 30 s. List the `application-devices` of the board.

A firmware with its own USB identity (not the identity of the Arduino sketch) needs it in the list
too. [An Arduino board with a 1200-baud
touch](write-a-board-manifest.md#an-arduino-board-with-a-1200-baud-touch) shows the entries for the
Nano 33 BLE and how to add that identity.

## Use `cargo nanoflash`

The archives and the installation from the source give two commands: `nanoflash` and
`cargo-nanoflash`. Cargo runs the second one as a subcommand, so `cargo nanoflash <arguments>`
does the same as `nanoflash <arguments>`, with the same output and the same exit code:

```console
$ cargo nanoflash flash
$ cargo nanoflash monitor --baud-rate 9600
$ cargo nanoflash layout check
```

`cargo nanoflash flash` only flashes. It does not build the firmware: `cargo run` builds with the
target, the profile and the features that Cargo knows, and hands the ELF file to the runner. To
flash without `cargo run`, build first, and name the built ELF file as an image of the board
manifest, for example `../target/thumbv7em-none-eabihf/release/firmware`:

```console
$ cargo build --release && cargo nanoflash flash
```

## Related

- [Flash and monitor a Nano 33 BLE with cargo run](../tutorials/cargo-run-nano-33-ble.md)
- [Command line](../reference/command-line.md#nanoflash-run)
- [Build and cargo features](../reference/build-and-cargo.md#the-board-of-the-package)
