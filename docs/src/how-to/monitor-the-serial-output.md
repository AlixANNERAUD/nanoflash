# Monitor the serial output

`nanoflash monitor` shows what the application of a board writes to its serial port and sends what
you type.

```console
$ nanoflash monitor --board hardware/nano33ble/manifest.toml
monitoring /dev/ttyACM0 at 115200 baud; Ctrl-C quits
connected to /dev/ttyACM0
boot
```

## Choose the port and the speed

- The port is `--port`, else the only one that suits the board (`--board` gives its USB
  identities), else the only USB serial port.
- The port opens at 115200 baud. `--baud-rate` changes it.
- In a Cargo package with `[package.metadata.nanoflash]`, the board of the package is used without
  `--board`. Without a board, the monitor still works.

The notes go to standard error, and the output of the board goes to standard output, byte for byte.
You can redirect the output to a file.

## Type to the board

- **Line mode** (default): each line of standard input goes to the board with `\n` at its end. When
  standard input ends, the monitor goes on showing the output.
- **Raw mode** (`--raw`): each key goes to the board as the terminal encodes it, without waiting
  for the end of the line. The terminal goes back to its state when the command ends. When
  standard input is not a terminal, for example a pipe, the monitor sends its bytes to the board
  unchanged. It does not split lines, does not change line endings and does not quit on the byte
  `0x03`.

Ctrl-C quits in every mode, and the exit code is 0. In raw mode with a pipe, the byte `0x03` of
the pipe does not quit. A signal such as `SIGTERM` or `SIGHUP` also quits in every mode, with the
same exit code. With `--until`, `--fail-on` or `--timeout`, the exit code is 6: see [End the run
with a text or a time limit](#end-the-run-with-a-text-or-a-time-limit).

## Restart the board first

`--reset` first resets the board into its application through its bootloader, so that you see the
output from the start. It needs the protocol of the board: pass `--board`, or use a port with a
known USB identity.

## When the board restarts

When the board leaves (a reset, or a sketch that restarts its USB device), the monitor waits up to
30 s for the same device and opens it again. If the device does not come back, the exit code is 2.
Exit code 1 is an input error, such as an `--elf` file that does not exist.

## End the run with a text or a time limit

`--until`, `--fail-on` and `--timeout` end the monitor by itself, so that a run on a board passes
or fails like a test:

```console
$ nanoflash monitor --board hardware/nano33ble/manifest.toml \
    --until "all tests passed" --fail-on "panicked" --timeout 60s
```

- `--until <text>`: the run passes when a line contains the text. Exit code 0.
- `--fail-on <text>` (repeat it for more texts): the run fails when a line contains one of the
  texts. Exit code 4. It is checked before `--until` on the same line.
- `--timeout <duration>`, such as `30s` or `2m`: with `--until`, the run fails when the limit
  passes first, with exit code 5. Without `--until`, the run ends and passes if a device was open
  all the time: a smoke run. A device that is away when the limit passes is an error, exit code 2.

The last line of the output is the result: the event `result` with `--json`, else a line that
begins with `result:` on standard error. Ctrl-C, a signal or a closed pipe before the end gives
exit code 6, because a stop proves nothing. Always set `--timeout` in CI: `--until` alone waits
for ever on a silent device. These options need no terminal, so they work in CI. [Command
line](../reference/command-line.md#end-conditions) has the rules and the exit codes.

## Get JSON lines

`--json` prints one JSON object per line of output, each with its time (RFC 3339, UTC), and the
events `connected`, `disconnected` and `error`. A failure is the last line. With end conditions,
the event `result` is the last line.

```console
$ nanoflash monitor --port /dev/ttyACM0 --json
{"timestamp":"2026-11-24T09:30:01.250Z","event":"connected","port":"/dev/ttyACM0"}
{"timestamp":"2026-11-24T09:30:01.412Z","line":"boot"}
{"timestamp":"2026-11-24T09:30:09.870Z","event":"disconnected"}
```

[Command line](../reference/command-line.md#json-lines) lists every record.

## Related

- [Decode defmt logs](decode-defmt.md)
- [Flash and monitor with cargo run](use-the-cargo-runner.md)
