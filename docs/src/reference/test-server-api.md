# Test server interface

The hardware test server `nanoflash-server` has a REST interface over HTTP. A client creates a run of a firmware image on a board, reads its output, sends input to it and cancels it. The OpenAPI 3.1 document of the interface is [openapi.json](../test-server/openapi.json). The guide [Run a hardware test server](../how-to/run-a-hardware-test-server.md) tells how to set up the server.

## Conventions

- The server speaks HTTP/1.1 without TLS. A reverse proxy in front of it does TLS.
- Every operation needs the header `Authorization: Bearer <token>`, except `GET /health`, `GET /openapi.json` and the old interface.
- Paths are strict: a trailing slash gives `404`.
- Members of JSON objects are in kebab case. Times are RFC 3339 in UTC with milliseconds, such as `2026-12-09T10:00:00.000Z`.
- An error is a [problem detail](#problem-types), with the content type `application/problem+json`.
- The identifier of a run is a UUID version 7 in lower-case hyphenated form. The server accepts no other form: any other text gives `404 run-not-found`.

## Operations

| Request | Answer | Token |
| --- | --- | --- |
| `GET /health` | `200`, the text `ok` | No |
| `GET /openapi.json` | `200`, the OpenAPI document | No |
| `GET /targets` | `200`, the targets of the client | Yes |
| `POST /targets/{name}/runs` | `201`, the run, with `Location` | Yes |
| `GET /runs` | `200`, the runs that the client can see | Yes |
| `GET /runs/{identifier}` | `200`, the run | Yes |
| `GET /runs/{identifier}/output` | `200`, `application/x-ndjson` | Yes |
| `POST /runs/{identifier}/input` | `204` | Yes |
| `POST /runs/{identifier}/cancel` | `202`, the run | Yes |
| `POST /targets/{name}/run` | `410`, deprecated | No |

## Targets

`GET /targets` answers with an array. Each element has these members:

| Member | Type | Meaning |
| --- | --- | --- |
| `name` | string | The name of the target. |
| `busy` | boolean | `true` while a run or a recovery uses the board. |
| `queued` | integer | The number of runs that wait for the board. |

The list holds only the targets that the client can use.

## The run

```json
{
  "identifier": "01939f2e-7c4a-7d1b-9a51-3f0c2b7e8a10",
  "target": "nano33ble-1",
  "client": "firmware-ci",
  "state": "finished",
  "queue-position": null,
  "created-at": "2026-12-09T10:00:00.000Z",
  "started-at": "2026-12-09T10:00:05.120Z",
  "finished-at": "2026-12-09T10:00:31.004Z",
  "records": 412,
  "exit-code": 0,
  "stopped-by": null,
  "until": "all tests passed",
  "fail-on": ["panicked"],
  "timeout": "60s",
  "raw": false
}
```

| Member | Meaning |
| --- | --- |
| `identifier` | The UUID version 7 of the run. The server gives it when the upload of the image starts. |
| `target` | The name of the target. |
| `client` | The name of the client that created the run. Every client of the target can see the run. |
| `state` | `queued`, `running` or `finished`. `finished` is the final state. |
| `queue-position` | 1 for the run that starts next on the target. `null` when the run is not queued. For a very short time after the worker takes a run, a queued run can have `null`. |
| `created-at`, `started-at`, `finished-at` | The times. `started-at` is `null` until the run starts and for a run that never leaves the queue. `finished-at` is `null` until the run is finished. |
| `records` | The number of records in the output so far. A client that read `records` records of a finished run has all of them. |
| `exit-code` | The exit code of the command. `null` until the run ends, and for a run that never left the queue. 255 when the server could not start the command or could not get its exit code. |
| `stopped-by` | Why the server ended the run. See the next list. |
| `until`, `fail-on`, `timeout` | The end conditions of the request. `timeout` is the value that the server uses after it limits the request to `maximum-timeout`. |
| `raw` | `true` when the request asked for raw input mode (see "Create a run"). `false` for line mode. |

Values of `stopped-by`:

- `null`: the command ended by itself, and nothing cut it.
- `cancel`: a client cancelled the run.
- `deadline`: the time limit of the run passed.
- `queue-wait`: the run waited for the board for `queue-wait` of the server and never started.
- `output-limit`: the output reached `maximum-output-size`.
- `storage-failure`: the server could not write the output.
- `shutdown`: the server stopped.

`output-limit` and `storage-failure` can come with an `exit-code` that is not `null`. In that case the command ended by itself and the server then stopped reading its output. `exit-code` is the exit code of the command, and the output is not complete. A client takes the exit code from `exit-code` when it is not `null`. It reads `stopped-by` alone only for a run that has no exit code.

The server deletes a finished run after `run-retention`. It deletes the oldest finished runs earlier when their output, with 4096 bytes for each run, passes `run-storage-size`, or when more than 1024 runs are finished. A deleted run and its output give `404 run-not-found`.

## Create a run

`POST /targets/{name}/runs` takes the image in the body, with the content type `application/octet-stream`.

| Parameter | Meaning |
| --- | --- |
| `until` | A text. The run ends with the result `passed` when a line of output contains it. |
| `fail-on` | A text. The run ends with the result `failed` when a line contains it. Repeat the parameter for more texts. |
| `timeout` | The time limit of the command, such as `60s`. The server lowers a value above its `maximum-timeout`. |
| `raw` | `true` or `false`. The default is `false`. With `true`, the server starts the command with `--raw`, and the command sends the bytes of the input requests to the board unchanged (see "Input"). In this mode, the command also gives out a part of a line that the board did not finish after 100 ms without a byte, or 200 ms after its first byte, as a `line` record with `"complete": false`: a prompt shows before its line feed (see "Output"). An empty value, any other value and a value that is given twice give `400 bad-parameter`. |

`raw=true` needs a `nanoflash` command on the server that accepts `--raw` with a pipe on standard input. An older command refuses `--raw`, and the run fails. An older server refuses the parameter `raw` with `400 bad-parameter`, because it does not know it.

The server checks the request in this order: the token (`401`), the name of the target (`404`), the access of the client (`403`), the parameters (`400`), the declared `Content-Length` (`413`), a place in the queue (`503`), then the body (`408`, `413`, `400`, or `503` when the server stops or fails during the upload). A request that fails creates nothing.

The server takes the place in the queue before the upload, so that the images on its disk stay bounded. When the whole image is on the disk, the run is `queued` and the server answers `201` with the run. The answer does not wait for the board. It has these headers:

- `Location: ../../runs/{identifier}`. The reference is relative, so it also works behind a proxy that adds a path prefix. A client can also build the address from its base address and `identifier`.
- `Cache-Control: no-store`.

The runs of a target start in the order in which their images were complete. `queue-wait` of the server limits how long a run stays `queued`, from the moment its image is complete. A run that waits longer finishes with `stopped-by` `queue-wait`.

A client that loses the answer `201` can find its run with `GET /runs?target=<name>`.

## List and read the runs

`GET /runs` answers with an array of runs of the targets that the client can use. The order is by identifier, newest first. When two uploads overlap, this order can differ from the order of `created-at`. The parameter `target=<name>` keeps the runs of one target. A target that does not exist, or that the client cannot use, gives an empty array: a filter never tells whether a target exists.

`GET /runs/{identifier}` answers with the run.

An unknown run, an expired run, a run of a target that the client cannot use and an identifier that is not valid all give `404 run-not-found`. The answer does not tell whether the run exists.

## Output

`GET /runs/{identifier}/output` answers with the records of the run, one JSON object on each line. The records are the records of `nanoflash run --json`, the notes `server-log` and, as the last record, `server-result`. The schema of one line is `StreamLine` in the OpenAPI document. The media type of the response names it with the extension `x-oai-itemSchema` (the OpenAPI Initiative extension that brings the `itemSchema` of OpenAPI 3.2 to 3.1).

`server-result` has these members:

| Member | Meaning |
| --- | --- |
| `record` | The text `server-result`. |
| `exit-code` | As in the run. |
| `timed-out-by-server` | `true` exactly when `stopped-by` is `deadline`. |
| `stopped-by` | As in the run. |

| Parameter | Meaning |
| --- | --- |
| `from` | The index of the first record to send. The default is 0. A value above `records` gives `400 bad-parameter`. The value `records` of a finished run gives `200` with an empty body. |
| `follow` | `true` or `false`. The default is `false`. |

An empty value, a value that is given twice and a value that is not valid give `400 bad-parameter`.

- With `follow=false`, the response holds the records that exist now, then it ends. A request without parameters never waits.
- With `follow=true`, the response holds the records that exist, then each new record, until `server-result`. The status line and the headers go out at once, also for a queued run. A followed read of a finished run ends at once.
- A followed response that stays silent for 15 seconds gets one empty line. An empty line is not a record and has no index. A client skips it. The empty line keeps a proxy with an idle timeout of 60 seconds from closing the connection.
- A client that does not read for `client-timeout` loses its connection. The run does not change.
- The headers are `Content-Type: application/x-ndjson`, `Cache-Control: no-store` and `X-Accel-Buffering: no`. The route has no compression: it would hold the lines back.

In raw mode, a `line` record can hold a part of a line: the record has `"complete": false` when the board sent no byte for 100 ms before the line feed, or when the part waited 200 ms from its first byte. A record that is not a `line` record, such as `defmt` or `disconnected`, ends the line: a part before it is never continued. The next record, with the rest of the line, starts with the next bytes. A client that shows the output writes the text of a record with `"complete": false` without a line feed. The `until` and `fail-on` texts of the run see the whole line, not the parts. The member belongs to the record, not to the line of the response: a client counts the lines of the response as before.

### Resume after a cut

A client counts the complete lines that it received, without the empty lines. After a cut, it drops an incomplete last line and asks again with `from` set to its count. The records that it already has do not come twice.

A response can also end without `server-result`, for example when the server cannot write the output (`storage-failure`). The client then reads `GET /runs/{identifier}`. When the run is `finished` and the client holds `records` records, the output is complete: the client ends with `exit-code` and `stopped-by`. With fewer records, it reads the rest with `follow=false`.

## Input

`POST /runs/{identifier}/input` writes the body, with the content type `application/octet-stream`, to the standard input of the command. The body has at most 65536 bytes.

- `204` means that the bytes are in the pipe of the command. It does not mean that the board got them. An empty body gives `204` and writes nothing.
- Only a `running` run takes input. A `queued` run, and a run whose command closed its standard input, give `409 run-not-running`. A `finished` run gives `409 run-finished`.
- The server checks the state of the run before it reads the body.
- In line mode (the default), `nanoflash run` sends each line to the board at `\n`. Input without a line end waits in the command. In raw mode (`raw=true` at the creation of the run), the command sends the bytes to the board as they come, unchanged: it does not wait for a line end. The command reads its standard input only after the flash: input that the server gets during the flash stays in the pipe, up to the capacity of the pipe (64 KiB on Linux). Above it, the answer is `503 input-full`. While the command waits for the serial port of the application, it keeps up to 64 KiB of input (lines in line mode, bytes in raw mode) and sends it when the port is open. When the input that waits would pass this limit, the command drops all input, also later input that fits, until the port is open. The application can still be starting then: send input when the output of the board shows that it is ready, for example with a `line` record that the board prints when it starts.
- The pipe stays open until the command ends. The interface has no end-of-input request.
- When the pipe stays full for `client-timeout`, the answer is `503 input-full` with `Retry-After: 1`. Its member `written` is the number of bytes that the server wrote. The client sends the rest of its bytes after `Retry-After`.
- The bytes of two requests do not mix when the pipe takes each request whole. After `input-full`, another request can write between the part that was written and the rest. A client that needs an order sends one request at a time.

## Cancel

`POST /runs/{identifier}/cancel` answers `202` with the run. It does not wait for the stop. The client sees the end in the output or in `GET /runs/{identifier}`.

- A `queued` run leaves the queue at once. It finishes with `stopped-by` `cancel` and `exit-code` `null`. The board is not touched.
- A `running` run gets `SIGKILL` for its process group. The server reads the last output, writes the `server-log` note `nanoflash-server: the run was cancelled, the server stopped the command` and `server-result` with `exit-code` 137 and `stopped-by` `cancel`, then recovers the board before the next run.
- When the command ends at the same time, the first ending wins. The cancel is a success in both cases.
- A `finished` run gives `409 run-finished`. A client that sends a cancel again after a cut treats `409` as a success.

## The old interface

`POST /targets/{name}/run` is the interface of the first versions of the server. It needs no token. The server reads and discards the body, within the limits of an upload, then answers `410 client-too-old`. The body of the answer holds the message `this server has a new interface: update nanoflash to use it` in `detail` and in `error`. An old client shows `error` to its user. A body that is too large or too slow gets `413` or `408`. A body that the server cannot read, such as a malformed chunk, gets `400 bad-parameter`. A server that stops answers `503 server-stopping`.

## Problem types

Every error body is a problem detail (RFC 9457) with the content type `application/problem+json`. These members are always present:

| Member | Meaning |
| --- | --- |
| `type` | The address of the heading of the cause on this page. |
| `title` | A short name of the cause. |
| `status` | The HTTP status. |
| `detail` | The message for a person. It names the target, the client or the values. |
| `error` | The same text as `detail`. Clients of the first versions of the server read this member. |

The member `written` is present only for `input-full`. One status can have several causes, so a client tells the causes apart with `type`. Each heading below is the end of a `type` address.

### unauthorized

Status `401`. The `Authorization` header is missing, is not `Bearer <token>`, or has an unknown token. The response has `WWW-Authenticate: Bearer`.

### forbidden-target

Status `403`. The client exists, and the configuration does not give it the target.

### unknown-target

Status `404`. No target has the name of the path.

### bad-parameter

Status `400`. A parameter of the query is not valid, is given twice when only one value is allowed, is empty, or is unknown. The server also uses it for `from` above the number of records, for a `Content-Length` that is not a number and for a body that the server cannot read.

### image-too-large

Status `413`. The image is larger than `maximum-image-size`. The server refuses a declared `Content-Length` above the limit before the upload. It also stops an upload that grows above the limit.

### image-too-slow

Status `408`. The image did not arrive in time: the whole image must arrive within `queue-wait`, and each part within `client-timeout`.

### empty-image

Status `400`. The body of the request is empty.

### queue-full

Status `503`. The queue of the target has no free place. The response has `Retry-After`.

### run-not-found

Status `404`. No run has this identifier, the run expired, the identifier is not in the lower-case hyphenated form, or the client cannot use the target of the run.

### run-not-running

Status `409`. The run takes no input now: it is `queued`, or its command closed its standard input.

### run-finished

Status `409`. The run is finished. It takes no input and no cancel.

### input-too-large

Status `413`. The body of an input request has more than 65536 bytes.

### input-too-slow

Status `408`. The body of an input request came slower than `client-timeout`.

### input-full

Status `503`. The command did not read its standard input for `client-timeout`. The member `written` is the number of bytes that the server wrote. The response has `Retry-After: 1`. The client sends the rest after that time.

### not-found

Status `404`. No operation has this address.

### method-not-allowed

Status `405`. The address exists, but not for this method. The response has the header `Allow`.

### server-stopping

Status `503`. The server is stopping and takes no new run.

### server-failure

Status `503`. The server cannot store the image or the output of the run, or it has an internal fault. The message is in `detail`.

### client-too-old

Status `410`. The client uses the old interface. Update `nanoflash` to use the new interface.

## Read a live output

Most generated clients read the whole body of a response before they return. They cannot read a followed output. Use a loop that reads the lines as they come. These loops skip the empty lines, stop at `server-result` and, when the connection is cut, ask again from the count of the records that they have. In the examples, `$SERVER` is the base address of the server and `$TOKEN` is the token of the client.

### curl and jq

```sh
run=$(curl -sS -X POST --data-binary @firmware.elf \
  -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/octet-stream" \
  "$SERVER/targets/board-1/runs?until=READY&timeout=60s")
identifier=$(printf '%s' "$run" | jq -r .identifier)
curl -sSN -H "Authorization: Bearer $TOKEN" \
  "$SERVER/runs/$identifier/output?follow=true" | jq --unbuffered -c .
```

`jq` skips the empty lines. `curl -N` turns off the output buffer. After a cut, repeat the second `curl` with `&from=<count>`.

### Python

```python
import json
import time

import requests


def follow(server, token, identifier, tries=60):
    seen = 0
    failures = 0  # the tries in a row that gave no new record
    while failures < tries:
        before = seen
        try:
            with requests.get(
                f"{server}/runs/{identifier}/output",
                params={"from": seen, "follow": "true"},
                headers={"Authorization": f"Bearer {token}"},
                stream=True,
                timeout=(10, 60),
            ) as response:
                response.raise_for_status()
                for line in response.iter_lines():
                    if not line:
                        continue  # a keep-alive line
                    try:
                        record = json.loads(line)
                    except ValueError:
                        break  # an incomplete last line: ask again
                    seen += 1
                    yield record
                    if record.get("record") == "server-result":
                        return
        except (requests.ConnectionError, requests.Timeout, requests.exceptions.ChunkedEncodingError):
            pass
        failures = 0 if seen > before else failures + 1
        time.sleep(1)
    raise TimeoutError(f"no new record after {tries} tries")
```

### TypeScript

```ts
const sleep = (milliseconds: number) => new Promise((resolve) => setTimeout(resolve, milliseconds));

async function* follow(
  server: string,
  token: string,
  identifier: string,
  tries = 60,
): AsyncGenerator<Record<string, unknown>> {
  let seen = 0;
  let failures = 0; // the tries in a row that gave no new record
  while (failures < tries) {
    const before = seen;
    let response: Response | undefined;
    try {
      response = await fetch(`${server}/runs/${identifier}/output?from=${seen}&follow=true`, {
        headers: { Authorization: `Bearer ${token}` },
      });
    } catch {
      // No connection: try again.
    }
    if (response !== undefined) {
      if (!response.ok || response.body === null) {
        throw new Error(`the server answered ${response.status}: ${await response.text()}`);
      }
      const reader = response.body.getReader();
      const decoder = new TextDecoder();
      let rest = "";
      for (;;) {
        let chunk: ReadableStreamReadResult<Uint8Array>;
        try {
          chunk = await reader.read();
        } catch {
          break; // The connection was cut. The text of an incomplete line is dropped with `rest`.
        }
        if (chunk.done) break;
        rest += decoder.decode(chunk.value, { stream: true });
        for (let end = rest.indexOf("\n"); end >= 0; end = rest.indexOf("\n")) {
          const line = rest.slice(0, end);
          rest = rest.slice(end + 1);
          if (line === "") continue; // a keep-alive line
          const record = JSON.parse(line); // a complete line is always JSON
          seen += 1;
          yield record;
          if (record.record === "server-result") return;
        }
      }
    }
    failures = seen > before ? 0 : failures + 1;
    await sleep(1000);
  }
  throw new Error(`no new record after ${tries} tries`);
}
```

`fetch` has no read timeout. A connection that stays open without data (a half-open connection) blocks `reader.read()` until the caller aborts it: pass a new `AbortSignal` with a time limit to each call of `fetch` when this case matters. The limit covers the whole response, not the time without data: when it cuts a followed response, the loop above asks again from `seen`.
