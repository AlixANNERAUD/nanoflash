# Script a serial session

Use a script when a board asks a question on its serial port and a person would type the answer:
a login prompt, a menu, a bootloader that waits for a key. The script waits for the text that it
expects, sends the answer, and ends the run with an exit code. This page shows the common cases.
The full rules are in [Scripted sessions](../reference/command-line.md#scripted-sessions).

A serial port has no handshake, so a script that sends keys while the board still boots can send
them to nobody, or to the wrong program. The `answer` step avoids this. It sends only when the
board is quiet.

## Log in to a shell

Write the script in a file, here `login.script`:

```text
# Wait for the board to be quiet, then answer the last login prompt, once.
quiet 500ms
answer 'login: ' send "root\r" timeout 60s
answer 'Password: ' send "secret\r" timeout 10s
expect '# $' timeout 10s
send "uname -a\r"
expect 'Linux .*\r\n' timeout 5s
```

Run it on a board that is already running:

```console
$ nanoflash monitor --port /dev/ttyUSB0 --expect login.script --timeout 120s
```

Or flash, then run it:

```console
$ nanoflash run firmware.elf --board boards/my-board.toml --expect login.script --timeout 120s
```

The command exits with 0 when the last step ends. It exits with 5 when a step does not finish
in its time limit, or when `--timeout` passes first.

## Why `answer` and not `expect` then `send`

`expect 'login: '` followed by `send "root\r"` sends as soon as the text appears. That is wrong
for a board that prints the prompt more than once, or that prints it before the program that
reads the answer runs. The first prompt would get the answer, and the second prompt would get
nothing, or the answer would arrive in the middle of the boot text.

`answer` waits until the board sent no byte for the quiet time. Then it looks at the last text
that the board sent. It sends only when the last match of the prompt is at the end of that text
(white space can follow it). Then it forgets all the text. Three cases follow.

- The board prints the prompt twice: the script answers the second prompt, once.
- The board prints the prompt and then more text: the prompt is stale, and the script waits for a
  new one. After the time limit of the step, the run fails with exit code 5.
- A later step waits for the same prompt: it needs a new prompt. The script never answers one
  prompt twice.

Use a quiet time longer than the longest pause that the board makes between two writes of its
boot text. The default is 500 ms.

## Keep secrets out of the logs

The output of the board goes to standard output, and the board may echo what you send. The
`sent` records of `--json` tell the step and the number of bytes that it sent, never the bytes.
The number tells the length of a password. If the
board echoes a password, take the password out of the log of your CI system.

Do not put a password in a script that you commit. Write the script from a secret of your CI
system just before the run.

## Use it in a test

Combine the script with `--fail-on` to fail fast on a known error text:

```console
$ nanoflash run firmware.elf --expect smoke.script --fail-on panicked --fail-on "ERROR" --timeout 90s
```

| Exit code | Meaning |
| --- | --- |
| 0 | The script finished. |
| 4 | A line contained a `--fail-on` text. |
| 5 | A step did not finish in its time limit, or `--timeout` passed, or a replay ended. |
| 6 | A signal, Ctrl-C or a closed pipe stopped the run. |

With `--json`, the last line is the `result` record. For a step that did not finish, it names
the step, the pattern, the time limit and the end of the text that the board sent, so a CI
system can show why the run failed.

## Limits

- `--expect` does not work with `--until`, `--raw`, `--remote` or `--no-monitor`.
- The keyboard sends nothing during a script.
- A pattern matches bytes, with ASCII classes. A letter with an accent does not match `\w`.
- A pattern can match a part of a text that the board still sends. Match a delimiter after the
  value, such as `\r\n`.
- Colour codes that the board sends after a prompt make the prompt stale, unless the pattern
  includes them.
- The text that waits for a match is at most 64 KiB. The oldest bytes are dropped when a board
  sends more without a match.
- In a library or in the browser, use the same rules through the session API: see
  [Sessions](../reference/library.md#sessions).
