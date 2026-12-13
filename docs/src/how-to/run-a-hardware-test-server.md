# Run a hardware test server

A hardware test server lets a continuous integration (CI) job run firmware on real boards that
are plugged into another machine. `nanoflash-server` runs on that machine. It takes a firmware
image over HTTP, runs it on one board with `nanoflash run`, and keeps the output and the result
for the client to read.

The client is `nanoflash run --remote`. A board with the protocol `dfu` or `uf2` cannot be a
target of the server yet: `nanoflash run` refuses it, because the board has no serial port to watch.

## What the server does

The server keeps each test as a run, a resource with its own address. A client creates a run,
reads its output, sends input to it and cancels it with separate requests. A client that loses
its connection reads the output again from the record where it stopped.

For each request that creates a run, the server does these steps:

1. The server checks the token of the client and the parameters of the request.
2. The server reserves a place in the queue of the board. A request to a full queue gets `503`.
3. The server writes the image into the directory of the run, `runs/<identifier>`, in the state
   directory. The identifier is a UUID version 7 that the server gives when the upload starts.
4. The server answers `201 Created` with the run when the whole image is on the disk. The run is
   `queued`.
5. The server waits for the board. One worker task for each board takes the queued runs in the
   order in which their images were complete, one run at a time. Different boards run in
   parallel. The order of the images can differ from the order of the requests.
6. The server runs `nanoflash run <image> --board <manifest> [--board-identifier <board>] --port
   <port> --json [--until=<text>] [--fail-on=<text>]... --timeout <time>`, without a shell. The
   standard input of the command is a pipe that the run keeps open.
7. The server writes each line of standard output to the output file of the run,
   `output.ndjson` in its directory, and each line of standard error as a record
   `{"record":"server-log","text":"..."}`. The server does not store the empty lines of standard
   output.
8. The server writes the last line, `{"record":"server-result","exit-code":<n>,"stopped-by":<text
   or null>,"timed-out-by-server":<bool>}`.
9. The server deletes the image, and runs the recovery command of the board when the run needs
   it. The run is `finished` before the recovery starts: the run does not wait for it, and the
   board takes no other run until the recovery ends.

The states of a run are `queued`, `running` and `finished`. `finished` is the only final state.
The command writes to a file and never waits for a client. A client that reads slowly, or not at
all, does not slow the command, and a client that leaves does not stop the run.

A client reads the output with `GET /runs/<identifier>/output`. With `follow=true`, the response
stays open, also while the run is queued, and ends after `server-result`. When the server wrote
nothing for 15 seconds, it writes one empty line. An empty line is not a record: clients skip
it. It keeps a proxy with an idle timeout from closing the connection.

A client sends input with `POST /runs/<identifier>/input` and cancels the run with
`POST /runs/<identifier>/cancel`. The server writes the input to the standard input of the
command. `204` means that the bytes are in the pipe, not that the board got them. `nanoflash run`
in line mode sends a line to the board at its line end (`\n`): input without a line end waits in
the command. The command reads its standard input only after the flash: input that arrives during
the flash stays in the pipe, up to the capacity of the pipe (64 KiB on Linux), and the server
answers `503 input-full` above it. While the command waits for the serial port of the board, it
keeps up to 64 KiB of input and sends it when the port is open. When the input that waits would
pass this limit, the command drops all input, also later input that fits, until the port is open.
Send input when the output of the board shows that it is ready. `nanoflash run --remote` sends
each complete line of its standard input, and with `--raw` the keys or the bytes of its standard
input as they come. The server accepts
input only for a `running` run: a `queued` or `finished` run answers `409`.

To send bytes to the board without line handling, create the run with `raw=true`. The server
then starts the command with `--raw`, and the command sends the bytes of each input request to
the board as they come, unchanged. This needs a `nanoflash` command on the server that accepts
`--raw` with a pipe on standard input. An older command refuses `--raw`, and the run fails. An
older server refuses the parameter with `400 bad-parameter`.

### Bounds

Every wait of a run is bounded, so that a run always ends and gives the board back:

- an upload takes at most `queue-wait`, and a client that sends no part of its image for
  `client-timeout` gets `408`,
- a run stays `queued` for at most `queue-wait`, counted from the moment when its image is
  complete. The server then finishes it with `stopped-by: queue-wait` and no exit code. The run
  never touches the board,
- the server stops a running command `timeout` + `flash-allowance` after its start
  (`stopped-by: deadline`),
- the output of a run is at most `maximum-output-size`. Past it, the server stops the command
  (`stopped-by: output-limit`),
- when the server cannot write the output file, it stops the command
  (`stopped-by: storage-failure`),
- once the command has ended, the server reads the rest of its output until no new line comes
  for 2 s, and at most 10 s or `client-timeout`, the longer of the two. When it stops reading
  before the end of the output, a `server-log` record tells the client,
- a client that does not read a response for `client-timeout` loses its connection. The run does
  not change.

Without a client, a run still holds the board for at most `maximum-timeout` +
`flash-allowance`, plus the stop of the command (at most 5 s after `SIGKILL`), the end of its
output (at most the longer of 10 s and `client-timeout`) and the recovery of the board (at most
`recover-timeout`, plus 5 s after `SIGKILL` and 2 s for its output). `nanoflash run --remote`
cancels the run when it gets a signal and when it cannot follow the output any more, so a run
stays on the server only when the client dies without a signal, or when its cancel does not
reach the server.

`stopped-by` is `null` when the command ended by itself and nothing cut it. A cancel gives
`cancel`. The values `output-limit` and `storage-failure` can come with an `exit-code` that is
not `null`: the command ended by itself, and the server then stopped reading its output. The
`exit-code` is the exit code of the command, and the output is not complete.
`nanoflash run --remote` keeps that exit code and prints a note that the output is not complete.

To stop a command, the server sends `SIGKILL` to its process group. A process that the command
starts in a new session (`setsid`) leaves the group and does not get the signal: the service
manager stops it with the service (see the systemd unit below).

When the server gets `SIGTERM` or `SIGINT`, it stops accepting connections and stops every
running command. It reads the rest of their output for at most 2 s, and writes the `server-log`
and `server-result` records. Queued runs finish with `stopped-by: shutdown`. The server waits at
most 15 s for the runs and the connections, and ends. It does not run the recovery commands
then, and it stops a recovery command that runs, with its process group.

### Retention

The server keeps the metadata of the runs in memory and their output on the disk. A finished run
and its output stay for `run-retention` after the end. The server counts the output of each
finished run plus 4096 bytes for its files. When this total passes `run-storage-size`, or when
more than 1024 runs are finished, the server deletes the oldest finished runs first. A queued or
running run is never deleted. After the deletion, the run answers `404`.

The runs do not survive a restart. At start, the server deletes the directory `runs` of the
state directory. A client that asks for a run of the old process gets `404`, and
`nanoflash run --remote` reports that the run is lost.

The server needs a `nanoflash` command that has the options `--until`, `--fail-on` and `--timeout`
of `nanoflash run`.

## Install

The server runs on Linux and the other Unix systems: it stops the commands through their process
groups. The crate is not on crates.io. Build it from the repository:

```sh
cargo install --locked --path crates/nanoflash-server
```

Install `nanoflash` on the same machine (see [Install nanoflash](install.md)).

## Write the configuration

The configuration is a TOML file. Start the server with it:

```sh
nanoflash-server --configuration /etc/nanoflash-server/server.toml
```

```toml
listen = "127.0.0.1:8080"
command = "nanoflash"
state-directory = "/var/lib/nanoflash-server"
maximum-image-size = "16 MiB"
maximum-output-size = "32 MiB"
run-retention = "1h"
run-storage-size = "1 GiB"
default-timeout = "60s"
maximum-timeout = "10m"
flash-allowance = "5m"
queue-length = 8
queue-wait = "15m"
recover-timeout = "60s"
client-timeout = "30s"
maximum-connections = 256

[[target]]
name = "nano33ble-1"
manifest = "boards/nano33ble.toml"
board = "arduino-nano-33-ble"
port = "/dev/serial/by-id/usb-Arduino_Nano_33_BLE_0123456789ABCDEF-if00"
recover = ["uhubctl", "--location", "1-1", "--ports", "2", "--action", "cycle"]

[[client]]
name = "firmware-ci"
token-sha256 = "2bb80d537b1da3e38bd30361aa855686bde0eacd7162fef6a25fe97bf527a25b"
targets = ["nano33ble-1"]
```

The server checks the whole file at start-up and stops with an error that names the field: an
unknown field, two targets or two clients with the same name, a digest that is not 64 hexadecimal
characters, a client that names an unknown target, a manifest that cannot be read, a `board` that
the manifest does not have, a `default-timeout` longer than `maximum-timeout`, and a
`run-storage-size` smaller than `maximum-output-size` plus 4096 bytes. The server also refuses to
start when it cannot delete the directory `runs` of its state directory.

### Top-level fields

| Field | Default | Meaning |
| --- | --- | --- |
| `listen` | (required) | The IP address and the port of the server. Keep it on `127.0.0.1` behind a reverse proxy. |
| `command` | `"nanoflash"` | The `nanoflash` command. A name without `/` is found in `PATH`; a path is relative to the configuration file. |
| `state-directory` | see below | The directory of the runs. The server creates it with mode `0700`, and locks the file `lock` in it: a second server on the same directory does not start. Each run has a directory `runs/<identifier>` in it, with its image and `tmp`, the temporary files of the command (both until the command ends), and its output, the file `output.ndjson`. At start-up the server deletes the directory `runs` (and the directory `jobs` of older servers): the runs do not survive a restart. |
| `maximum-image-size` | `"16 MiB"` | The largest image, as a size of the layout files (`4096`, `0x1000`, `512 KiB`). A larger request gets `413`. |
| `maximum-output-size` | `"32 MiB"` | The largest output of one run. Past it, the server stops the command (`stopped-by: output-limit`), writes a `server-log` record and recovers the board. |
| `run-retention` | `"1h"` | How long a finished run and its output stay after the end of the run. |
| `run-storage-size` | `"1 GiB"` | The largest total output of the finished runs, with 4096 bytes for each finished run. Past it, the server deletes the oldest finished runs first. It must be at least `maximum-output-size` plus 4096 bytes. The server also keeps at most 1024 finished runs. |
| `default-timeout` | `"60s"` | The `--timeout` of a request that gives none. |
| `maximum-timeout` | `"10m"` | The largest `--timeout`. A longer `timeout` of a request becomes this one. |
| `flash-allowance` | `"5m"` | The time for the flash. The server stops the command `timeout` + `flash-allowance` after the start. |
| `queue-length` | `8` | The number of runs that each target holds before they start, with the uploads in progress (1 to 1024). A request to a full queue gets `503` with `Retry-After`. |
| `queue-wait` | `"15m"` | How long a request can take to send its image (else `408`), and how long a run can stay `queued`, counted from the moment when its image is complete. After that wait, the run is `finished` with `stopped-by: queue-wait`. The creation of a run never waits for the board. |
| `recover-timeout` | `"60s"` | How long the recovery command can run before the server stops it. |
| `client-timeout` | `"30s"` | How long a client can stay silent: before the end of the header of its request (else the server closes the connection), between two parts of its image (else `408`), for the whole body of an input request (else `408`), and without reading a response (else the server closes the connection). The run does not change. |
| `maximum-connections` | `256` | The number of connections the server serves at the same time (1 to 65536). Past it, the server accepts no new connection until one ends. |

Durations are written as `30s`, `500ms`, `10m` or `1h 30m`, up to one week. Without
`state-directory`, the server uses `$STATE_DIRECTORY` (which systemd sets for `StateDirectory=`),
else `$XDG_STATE_HOME/nanoflash-server`, else `~/.local/state/nanoflash-server`. A relative
`state-directory` is relative to the configuration file. The server never uses `/tmp`.

The worst case on the disk for each target is `queue-length` images of `maximum-image-size`, plus
the image and one output of `maximum-output-size` of the running command. The finished runs add
at most `run-storage-size` for the whole server. With the defaults, one target needs
8 × 16 MiB + 16 MiB + 32 MiB, which is 176 MiB, and the server adds 1 GiB for the finished runs.
The temporary files of the running command come in addition, for example an Espressif application
image that `nanoflash run` builds from an ELF image.

### `[[target]]`: a board

| Field | Meaning |
| --- | --- |
| `name` | The name in the address `/targets/{name}/runs`: letters, digits, `.`, `_` and `-`. |
| `manifest` | The board manifest (see [Write a board manifest](write-a-board-manifest.md)), relative to the configuration file. |
| `board` | Optional. The board of the manifest, when it has several (`--board-identifier`). |
| `port` | The serial port of the board. |
| `recover` | Optional. The command that recovers the board, as a list: the program, then its arguments. |

### `[[client]]`: a client

| Field | Meaning |
| --- | --- |
| `name` | The name of the client in the log: letters, digits, `.`, `_` and `-`. |
| `token-sha256` | The SHA-256 digest of the token of the client, from `nanoflash-server hash-token`. |
| `targets` | The names of the targets that the client can use, or `["*"]` for all of them. |

## Make a token

The configuration holds only the digest of each token, so a copy of the file does not give
access to the boards.

1. Generate a random token on your own computer:

   ```sh
   openssl rand -hex 32
   ```

2. Compute its digest:

   ```sh
   nanoflash-server hash-token
   ```

   The command reads the token from standard input (paste it, then press Ctrl-D) and prints the
   digest. Reading from standard input keeps the token out of the shell history. A token has
   visible ASCII characters only (bytes `0x21` to `0x7E`), because the header `Authorization`
   cannot carry other bytes: the command refuses any other token.

3. Put the digest in `token-sha256` of the `[[client]]` of the CI job.
4. Put the token in a secret of the CI system, for example a GitHub Actions repository secret.
   The client sends it as `Authorization: Bearer <token>`.

To revoke a token, delete its `[[client]]` and restart the server.

## Put a reverse proxy in front

The server speaks plain HTTP/1.1. Put a reverse proxy in front of it for TLS, for example nginx
or Caddy, and keep `listen` on `127.0.0.1`. Set the proxy for streamed requests and responses:

- raise the maximum body size to `maximum-image-size` or more,
- turn the buffering of the request and of the response off. The upload then goes to the server
  as it arrives, and each line of the output goes to the client at once,
- keep the read timeout longer than `client-timeout`. An input request can wait for
  `client-timeout` before the server answers `503 input-full`. A followed response needs no long
  read timeout: the server writes an empty line every 15 seconds in it, also while the run is
  queued. A client that loses its connection reads the output again.

For nginx (`proxy_read_timeout` is the longest silence between two reads from the server; its
default of 60 seconds is enough for the default `client-timeout` of 30 seconds):

```nginx
location / {
    proxy_pass http://127.0.0.1:8080;
    proxy_http_version 1.1;
    client_max_body_size 16m;
    proxy_buffering off;
    proxy_request_buffering off;
}
```

The server also sends `X-Accel-Buffering: no` on the output, which turns off the buffer of nginx
for that response. The setting `proxy_request_buffering off` stays necessary: otherwise nginx
reads the whole image before it sends it to the server.

For Caddy:

```text
boards.example.org {
    request_body {
        max_size 16MB
    }
    reverse_proxy 127.0.0.1:8080 {
        flush_interval -1
    }
}
```

The header `Location` of a new run is a relative reference (`../../runs/<identifier>`). So the
proxy can serve the server under a path prefix, such as `/boards/`. `nanoflash run --remote` takes
the prefix in its `--remote` address.

## Run it with systemd

```ini
# /etc/systemd/system/nanoflash-server.service
[Unit]
Description=nanoflash hardware test server
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=/usr/local/bin/nanoflash-server --configuration /etc/nanoflash-server/server.toml
User=nanoflash
# Access to the serial ports.
SupplementaryGroups=dialout
StateDirectory=nanoflash-server
StateDirectoryMode=0700
# One file descriptor for each connection and about four for each running command.
LimitNOFILE=4096
# Stop every process of the service, also those that left the process group of their command.
KillMode=control-group
# The server waits at most 15 s for its runs when it stops.
TimeoutStopSec=30
Restart=on-failure
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true

[Install]
WantedBy=multi-user.target
```

The group of the serial ports is `dialout` on Debian and Ubuntu, and `uucp` on Arch Linux and
Fedora. When the server stops, systemd stops every process that is left in the service, the running
`nanoflash` commands and the processes that they started included. The server writes its log to
standard error: read it with `journalctl --unit nanoflash-server`.

## Give each board a stable port name

Names such as `/dev/ttyACM0` change with the order in which the boards appear. Use the names in
`/dev/serial/by-id/`, which contain the serial number of the USB device:

```sh
ls -l /dev/serial/by-id/
```

Boards with a 1200-baud touch (SAM-BA and AVR109) come back in their bootloader as another USB
device, with another name in `/dev/serial/by-id/`. Give the port of the application: `nanoflash`
finds the bootloader by the USB identities of the manifest (`bootloader-devices`).

When two boards have no serial number, use `/dev/serial/by-path/`, which names the USB port.

## Recover a board

A board can stop answering: a firmware that crashes the USB stack, a bootloader that hangs. The
server runs the `recover` command of the target after a run that the server stopped
(`stopped-by` is `deadline`, `cancel`, `output-limit` or `storage-failure`), and after a run
that ends with exit code 2, which `nanoflash` uses for device errors. A cancel of a run that is
still `queued` needs no recovery: the board was not touched. A run that ends with `queue-wait`
or `shutdown` needs none either.

The run is `finished` when the recovery starts. The next run of the board starts after the
recovery. The server writes the result of the recovery to its log.

A USB hub that can switch the power of each port lets [uhubctl](https://github.com/mvp/uhubctl)
power-cycle one board:

```sh
uhubctl                                   # list the hubs, their locations and ports
uhubctl --location 1-1 --ports 2 --action cycle
```

```toml
recover = ["uhubctl", "--location", "1-1", "--ports", "2", "--action", "cycle"]
```

uhubctl needs write access to the hub. Give it to the user of the server with a udev rule, as
the uhubctl documentation describes. Most hubs switch the power of all their ports together:
check the list of compatible hubs before you buy one.

## The HTTP interface

| Request | Answer |
| --- | --- |
| `GET /health` | `200` with `ok`. No token needed. |
| `GET /openapi.json` | `200` with the OpenAPI document. No token needed. |
| `GET /targets` | `200` with the targets that the client can use: `name`, `busy` and `queued` (the number of runs that wait for the target). |
| `POST /targets/{name}/runs` | `201` with the run and the header `Location`. The body is the image. |
| `GET /runs` | `200` with the runs that the client can see, the newest first. The query `target` keeps the runs of one target. |
| `GET /runs/{identifier}` | `200` with the run. |
| `GET /runs/{identifier}/output` | `200` with `application/x-ndjson`: the records of the run, one for each line. The query `from` is the index of the first record. With `follow=true` the response stays open until `server-result`. |
| `POST /runs/{identifier}/input` | `204` when the bytes are in the standard input of the command. The body is at most 64 KiB. |
| `POST /runs/{identifier}/cancel` | `202` with the run. |

Every address except `GET /health`, `GET /openapi.json` and the old `POST /targets/{name}/run`
needs the header `Authorization: Bearer <token>`. Errors are
problem details (RFC 9457, `application/problem+json`) with a `type` that names the cause.
[The reference](../reference/test-server-api.md) lists the operations, the members of a run, the
problem types and the way to read a live output. The [OpenAPI
document](../test-server/openapi.json) describes the same interface for client generators.

The body of `POST /targets/{name}/runs` is the image as `nanoflash run` takes it: an ELF file, a
binary image or Intel HEX. The server names the file from its first bytes, so that
`nanoflash run` reads it in the correct format. The query parameters are optional: `until`,
`fail-on` (repeatable) and `timeout`.

The server checks the name of the target before the access of the client: a client gets `404`
for a name that no target has, and `403` for a target that it cannot use. So a client can learn
the names of the targets that it cannot use, but not use them. For a run, the server answers
`404` when the run does not exist, has expired, or belongs to a target that the client cannot
use: the answer does not tell which. Every client that can use a target sees all the runs of that
target, with the name of the client that created each one.

A client that reads the interface directly finds the rules in [the
reference](../reference/test-server-api.md): the form of a run identifier, the order of
`GET /runs`, the bad parameters, the input after `503 input-full`, a cancel after a cut, and a
response that ends without `server-result`.

A client that has the version 0.2.0 or older sends the image to the old address
`POST /targets/{name}/run`. The server reads the body and answers `410` with the type
`client-too-old`: the message tells the user to update `nanoflash`.

In `server-result`, `exit-code` is the exit code of `nanoflash`, or 128 + the signal number when a
signal stopped it (137 when the server stopped it), or 255 when the server could not start the
command or could not get its exit code. It is `null` for a run that never left the queue.
`stopped-by` tells why the server ended the run: `cancel`, `deadline`, `queue-wait`, `output-limit`,
`storage-failure` or `shutdown`.
