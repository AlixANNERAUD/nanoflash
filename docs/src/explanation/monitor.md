# The serial monitor and defmt

`nanoflash monitor` shows what the application of a board writes to its serial port, and sends what
the user types. `nanoflash run` uses the same monitor after it flashes. This page explains the
choices behind it. The options are in [Command line](../reference/command-line.md#nanoflash-monitor).

## Why the monitor is in the command

The monitor is in `nanoflash-cli`, not in the library. It needs a clock, a terminal and threads,
and it must not reach the WebAssembly modules.

## Signals after the port opens

After it opens a port, the monitor sets DTR and RTS:

- both cleared for an Espressif board and for a port whose USB identity is Espressif or unknown,
  because a UART bridge may drive the reset and boot pins of an ESP32;
- DTR set for the others (a known AVR or SAM-BA identity), because Arduino sketches wait for DTR
  before they print.

A port that refuses the lines (a pseudo-terminal) only gets a note.

Linux and macOS set both lines when they open a port, and nanoflash then clears them one at a
time. It clears RTS first: RTS set alone is the reset state of the usual Espressif circuit, so the
other order restarts the board.

nanoflash writes DTR first in two cases:

- on Windows, because Windows only propagates DTR on a change of RTS;
- for the USB-OTG device of an ESP32-S2, ESP32-S3 or ESP32-P4. A firmware with the ESP-IDF
  console on this device restarts when RTS falls: into the boot loader when DTR is then set, else
  into its application. With DTR first, the start of the monitor restarts the application.

`--baud-rate 1200` is refused for a board whose reset is a 1200-baud touch, because that rate makes
the sketch restart into its bootloader.

## The port after `--reset`

`--reset` resets an Espressif board through its serial port. The monitor then reads that same port,
so it shows the first lines of the start. It does not keep the port when the device that it follows
is another one, for example when `application-devices` of the board does not name the port. For the
other protocols, the monitor opens the port again after the reset, and can miss the first lines.

## Devices that leave and come back

A reset, or a sketch that restarts its USB device, makes the device leave. The monitor then waits up
to 30 s for the same device and opens it again. "The same device" is the `application-devices` of
the board, else the exact USB identity of the port, else the same path. If it does not come back,
the exit code is 2.

## End conditions

A board on a serial bootloader has no exit signal, unlike a probe with semihosting. So the end of
a run comes from the output (`--until`, `--fail-on`) and from a time limit (`--timeout`). The
code is in `monitor/end.rs`. These are the choices behind it.

- **One loop.** The conditions are in the loop of `monitor`, so that `monitor` and `run` have them
  both. The monitor returns how it ended and prints the result itself, because it owns the
  console and the JSON records. The command only turns the ending into an exit code.
- **Lines.** The monitor splits the text into lines also in human mode when a text is watched,
  and a defmt record is a line. A line that a frame interrupts is complete, as in the JSON
  records. The unfinished line is checked when the run ends, so a last line without a line feed
  counts. A text is a plain substring, because a pattern needs a dependency and a syntax that the
  user must learn, and a test log rarely needs one.
- **Partial lines.** With `--json` and `--raw`, the monitor gives out the unfinished line after
  100 ms without a byte from the device, or 200 ms after the first byte of the part, as a record
  with `"complete": false`. The second limit is for a device that never pauses: a byte every
  50 ms would hold the part back until the line end. A remote shell on the board shows its
  prompt and the echo of the keys only this way, because it never ends them with a line feed.
  The check of the pause reads the clock of the end conditions, so a test moves it by hand. A
  replay has no clock to read: it gives out the part when its transcript waits for input or
  reaches a `! timeout` step, so the records of a replay do not depend on the speed of the reads.
  Only `--raw` turns the flush on: a consumer of the JSON lines without `--raw` keeps whole lines,
  and the human output needs no flush, because it shows every byte at once. A pause does not
  split a character of several bytes: the splitter keeps its bytes for the next part.
  The end conditions do not check a part. They check the whole line when it ends, so a text
  that the records split is found. The line stays at the longest line size: the check holds the
  text of at most 64 KiB of the device. A prompt on a line that never ends does not match
  `--until`: the line has no end.
- **Order.** `--fail-on` is checked before `--until` on the same line, so that a line such as
  `all tests passed, 1 error` fails.
- **Evidence.** A pass needs evidence: an `--until` line, or the whole time limit with a device.
  A run that the user, a signal or a closed pipe stops has none, and exit code 0 would let a CI
  job that kills the command, or a dropped SSH session, succeed. `ctrlc` merges `SIGINT`,
  `SIGTERM`, `SIGHUP` and the Ctrl-C key into one quit, so the exit code is 6 for all of them,
  also for a run with only `--fail-on`.
- **No device.** A time limit that passes while no port is open is not a pass: a firmware that
  crashes and drops its USB device would pass a smoke run. It is the error of the wait for the
  device, exit code 2. The monitor checks the limit after a read only when the device did not
  leave in the same turn, so that the result does not depend on the order of the clock.
- **The clock.** The monitor reads the time through the trait `Clock`, so that the tests move it
  by hand and sleep for no second. The limit is read after each read of the port, and it starts
  when the monitor starts.
- **Replay.** A replayed session that is used up counts as the end of the time, because the
  transcript is the whole life of the device. The result then says that the replay ended, not
  that the time limit passed. A run that ends on a text before the end of the transcript is an
  error, because the replay check wants the whole transcript: the monitor makes that check before
  it shows the result, so the result is the last output. The transcripts of the tests end at the
  line that decides.

## The defmt decoder

`monitor --elf <file>` decodes the defmt frames among the text of the port, with `defmt-decoder`, a
dependency of the command only. The decoder (`monitor/defmt.rs`) reads the table of the `.defmt`
section and the locations of the DWARF information.

- **Framing.** The decoder accepts the `rzcobs` encoding only. A frame in `rzcobs` never contains a
  `00` byte, so a frame can be found in a byte stream. The framing is the one of `esp-println`: the
  bytes `ff 00`, the frame, and the byte `00`. A plain stream of frames (`defmt-serial`) is not
  supported. Every other byte is text.
- **State machine.** The decoder is a state machine over the bytes, so a frame may span several
  reads, and the pieces do not depend on how the reads split the bytes (a property test checks
  it). A byte `ff` at the end of a read is kept until the next read decides.
- **Isolation.** Each frame is decoded by a new stream decoder, under `catch_unwind` (`guard.rs`): a
  panic or an error gives a malformed frame.
- **End of stream.** When the device leaves or the monitor ends, the decoder ends its stream
  (`finish`). The kept byte is text, and an unfinished frame is malformed, so half a frame of the
  old connection does not hide the text of the new one.
- **Order.** With `--json`, the unfinished line is emitted before a frame, so the order of the output
  is kept.
- **`run` decodes by itself.** `run` decodes the frames when its image is an ELF file with a defmt
  table. A table that it cannot use gives a note, not an error, because the user did not ask for
  decoding. `monitor --elf` with a file that has no table is an input error.

### Limits of the decoder

The limits that change what the user sees (a `ff 00` in plain text, the frame size of 4096 bytes,
the end of the process and the terminal in raw mode) are in [Decode defmt
logs](../how-to/decode-defmt.md#limits). This section gives their causes.

- The framing cannot tell a `ff 00` in plain text from the start of a real frame.
- The limit of 4096 bytes bounds the nesting of the formats in a frame, which `defmt-decoder` decodes
  recursively without a depth limit. A frame of more than 64 bytes is decoded on a thread with a
  stack of 64 MiB (the system fills it only when it is used), because a frame of 4096 bytes can nest
  about 3000 levels and overflows a smaller stack in a build without optimisation. If the thread
  cannot start, the frame is malformed.
- `defmt-decoder` 1.2.0 can still end the process. It reads the count of a `{=[?]}` argument from
  the frame and allocates the memory for that count before it reads an element. A count of
  `0xffffffff` fails the allocation, and Rust ends the process: `catch_unwind` does not catch it. A
  pre-parser of the frame would be needed to prevent it. The end skips the `Drop` of the console
  that restores the terminal.
- The tests do not cover the `file`, `line` and `module` of a frame: they need DWARF information in
  the fixture, and a hand-written one is long. The conversion is a copy of the fields of
  `defmt-decoder`.
