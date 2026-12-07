# Run a hardware test server

A hardware test server lets a continuous integration (CI) job run firmware on real boards that
are plugged into another machine. `nanoflash-server` runs on that machine. It takes a firmware
image over HTTP, runs it on one board with `nanoflash run`, and streams the output and the result
back.

The client is `nanoflash run --remote`.

## What the server does

For each request, the server:

1. checks the token of the client and the parameters of the request,
2. writes the image into a private directory below the state directory,
3. waits for the board in a first-in first-out queue (one job per board at a time; different
   boards run in parallel),
4. runs `nanoflash run <image> --board <manifest> [--board-identifier <board>] --port <port>
   --json [--until=<text>] [--fail-on=<text>]... --timeout <time>`, without a shell and with
   standard input closed,
5. sends each line of standard output to the client as it comes, and each line of standard error
   as a record `{"record":"server-log","text":"..."}`,
6. sends the last line, `{"record":"server-result","exit-code":<n>,"timed-out-by-server":<bool>}`,
7. deletes the image, and runs the recovery command of the board when the run needs it.

The server needs a `nanoflash` command that has the options `--until`, `--fail-on` and `--timeout`
of `nanoflash run`.

## Install

The crate is not on crates.io. Build it from the repository:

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
default-timeout = "60s"
maximum-timeout = "10m"
flash-allowance = "5m"
queue-length = 8
queue-wait = "15m"
recover-timeout = "60s"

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
unknown field, two targets or two clients with the same name, a digest that is not 64
hexadecimal characters, a client that names an unknown target, a manifest that cannot be read or
a `board` that the manifest does not have.

### Top-level fields

| Field | Default | Meaning |
| --- | --- | --- |
| `listen` | (required) | The IP address and the port of the server. Keep it on `127.0.0.1` behind a reverse proxy. |
| `command` | `"nanoflash"` | The `nanoflash` command. A name without `/` is found in `PATH`; a path is relative to the configuration file. |
| `state-directory` | see below | The directory of the images while they wait and run. The server creates it with mode `0700` and deletes the job directories that a stopped server left in it. |
| `maximum-image-size` | `"16 MiB"` | The largest image, as a size of the layout files (`4096`, `0x1000`, `512 KiB`). A larger request gets `413`. |
| `default-timeout` | `"60s"` | The `--timeout` of a request that gives none. |
| `maximum-timeout` | `"10m"` | The largest `--timeout`. A longer `timeout` of a request becomes this one. |
| `flash-allowance` | `"5m"` | The time for the flash. The server stops the command `timeout` + `flash-allowance` after the start. |
| `queue-length` | `8` | The number of requests that each target holds before they run (1 to 1024). A request to a full queue gets `503`. |
| `queue-wait` | `"15m"` | How long a request can take to send its image and wait for the board. After it, the request gets `503`. |
| `recover-timeout` | `"60s"` | How long the recovery command can run before the server stops it. |

Durations are written as `30s`, `500ms`, `10m` or `1h 30m`, up to one week. Without
`state-directory`, the server uses `$STATE_DIRECTORY` (which systemd sets for `StateDirectory=`),
else `$XDG_STATE_HOME/nanoflash-server`, else `~/.local/state/nanoflash-server`. A relative
`state-directory` is relative to the configuration file. The server never uses `/tmp`.

Each queue can hold `queue-length` images of `maximum-image-size` on the disk.

### `[[target]]`: a board

| Field | Meaning |
| --- | --- |
| `name` | The name in the address `/targets/{name}/run`: letters, digits, `.`, `_` and `-`. |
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
   digest. Reading from standard input keeps the token out of the shell history.

3. Put the digest in `token-sha256` of the `[[client]]` of the CI job.
4. Put the token in a secret of the CI system, for example a GitHub Actions repository secret.
   The client sends it as `Authorization: Bearer <token>`.

To revoke a token, delete its `[[client]]` and restart the server.

## Put a reverse proxy in front

The server speaks plain HTTP/1.1. Put a reverse proxy in front of it for TLS, for example nginx
or Caddy, and keep `listen` on `127.0.0.1`. Set the proxy for long, streamed responses:

- raise the maximum body size to `maximum-image-size` or more,
- raise the read timeout to `queue-wait` + `maximum-timeout` + `flash-allowance` or more: a job
  can wait in the queue and then run for that long,
- pass the response on line by line, without a buffer.

For nginx:

```nginx
location / {
    proxy_pass http://127.0.0.1:8080;
    proxy_http_version 1.1;
    client_max_body_size 16m;
    proxy_read_timeout 1800s;
    proxy_send_timeout 1800s;
    proxy_buffering off;
    proxy_request_buffering off;
}
```

The server also sends `X-Accel-Buffering: no`, which turns off the buffer of nginx for the
response.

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
Restart=on-failure
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true

[Install]
WantedBy=multi-user.target
```

The group of the serial ports is `dialout` on Debian and Ubuntu, and `uucp` on Arch Linux and
Fedora. When the server stops, systemd stops every process of the service, the running
`nanoflash` commands included. The server writes its log to standard error: read it with
`journalctl --unit nanoflash-server`.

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
server runs the `recover` command of the target after a run that the server stopped (deadline
passed or client disconnected), and after exit code 2, which `nanoflash` uses for device errors.
The next job of the board starts after the recovery. The server writes the result of the
recovery to its log.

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
| `GET /targets` | `200` with `[{"name": "...", "busy": false}]`: the targets that the client can use. |
| `POST /targets/{name}/run` | `200` with `application/x-ndjson`: the output of the run, line by line, then the `server-result` record. |

The body of `POST /targets/{name}/run` is the image as `nanoflash run` takes it: an ELF file, a
binary image or Intel HEX. The server names the file from its first bytes, so that
`nanoflash run` reads it in the correct format. The query parameters are optional: `until`,
`fail-on` (repeatable) and `timeout`.

Before the run starts, the server answers with a JSON body `{"error": "<message>"}` and one of
these status codes:

| Status | Cause |
| --- | --- |
| `400` | A bad parameter or an empty image. |
| `401` | No `Authorization: Bearer <token>` header, or an unknown token. |
| `403` | The client cannot use the target. |
| `404` | No target has this name. |
| `408` | The image did not arrive within `queue-wait`. |
| `413` | The image is larger than `maximum-image-size`. |
| `503` | The queue of the target is full, or the board stayed busy for `queue-wait`. The response has `Retry-After`. |

When the client disconnects, the server stops the command. In `server-result`, `exit-code` is the
exit code of `nanoflash`, or 128 + the signal number when a signal stopped it (137 when the
server stopped it).
