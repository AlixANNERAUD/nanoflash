# SPDX-License-Identifier: MIT OR Apache-2.0
"""Flash arduino/BOSSA's emulated SAM-BA bootloader with nanoflash and with bossac, and read the
flash of an emulated SAMD21 bootloader.

Usage: emulate.py --bossa DIRECTORY --nanoflash BINARY --directory DIRECTORY

Each scenario starts a fresh emulated Arduino Nano 33 BLE bootloader on a pseudo-terminal
(`SambaDevice` of BOSSA's tests/samba.py, which this script imports and runs, never copies),
runs one command against it, then checks the exit code, the JSON report, the emulated flash and
the events the emulator saw. Prints `<name> ok` or `<name> FAILED: <why>` per scenario and exits
with 1 if any failed.
"""

import argparse
import json
import random
import select
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
BOARD = HERE / "nano33ble.toml"
SAMD21_BOARD = HERE / "samd21.toml"
PAIR_BOARD = HERE / "pair.toml"
APPLICATION = ROOT / "crates/nanoflash/tests/images/application.bin"

# The Nano 33 BLE as the emulator models it: commands address the flash from 0x10000, the
# application start; a copy erases the 4 KiB pages it touches.
DEVICE = {"base": 0x10000, "flash_size": 0x100000, "erase_block": 4096}
APPLICATION_START = 0x10000
PAGE = 4096
TIMEOUT = 120

# The board of nano33ble.toml without its layout: `{image}` is placed by `offset`.
MANIFEST = """[[board]]
identifier = "arduino-nano-33-ble-emulated"
protocol = "samba"
chip = "nrf52840"
reset = "none"

[[board.image]]
offset = {offset:#x}
path = '{path}'
"""


class Failure(Exception):
    pass


# The device identifier of the SAMD21G18A, revision D (0x10010305), as the bootloader sends the
# word: little-endian.
SAMD21_IDENTIFIER = bytes([0x05, 0x03, 0x01, 0x10])
# The longest reply to `R` that the SAMD21 bootloaders of Arduino send intact over USB.
SAMD21_READ_LIMIT = 63
SAMD21_FLASH_SIZE = 0x40000


def samd21_class(samba):
    """The SAMD21 bootloader of ArduinoCore-samd (bootloaders/zero), as its source describes it:
    no `I`, the device identifier by `w`, flash addressed from 0, the command `R` that answers
    the raw bytes of memory, and the bug that corrupts a reply of 64 bytes or more over USB. A
    SambaDevice of BOSSA's tests with these commands added; none of its code is copied."""

    class Samd21Device(samba.SambaDevice):
        def __init__(self, corrupt_read_at=None, **options):
            super().__init__(base=0, flash_size=SAMD21_FLASH_SIZE, erase_block=256, **options)
            self.corrupt_read_at = corrupt_read_at
            self.memory[:] = random.Random(2026).randbytes(SAMD21_FLASH_SIZE)

        def command(self, command):
            kind = command[:1]
            arguments = [int(a, 16) for a in command[1:-1].split(b",") if a]
            if kind == b"V":
                self.trace.append(command.decode("ascii", "replace"))
                return b"v2.0 [Arduino:XYZP] Nov 23 2026 12:00:00\n\r"
            if kind == b"w" and arguments[:1] == [0x41002018]:
                self.trace.append(command.decode("ascii", "replace"))
                return SAMD21_IDENTIFIER
            if kind == b"W" and arguments[:1] == [0xE000ED0C]:
                self.trace.append(command.decode("ascii", "replace"))
                self.event("reset")
                return None
            if kind == b"R":
                self.trace.append(command.decode("ascii", "replace"))
                address, size = arguments
                self.event("read:0x%x:%d" % (address, size))
                data = bytearray(self.memory[address : address + size])
                broken = size > SAMD21_READ_LIMIT
                if self.corrupt_read_at is not None and address <= self.corrupt_read_at < address + size:
                    broken = True
                if broken and data:
                    data[0] ^= 0xFF
                return bytes(data)
            return super().command(command)

    return Samd21Device


def check(condition, why):
    if not condition:
        raise Failure(why)


def run(arguments):
    """Run a command; returns its exit code and its standard output and error as text."""
    try:
        completed = subprocess.run(
            arguments,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            errors="replace",
            timeout=TIMEOUT,
        )
    except subprocess.TimeoutExpired:
        raise Failure("%s did not finish within %d s" % (arguments[0], TIMEOUT))
    return completed.returncode, completed.stdout, completed.stderr


class Emulator:
    """One emulated bootloader, stopped when the scenario ends."""

    def __init__(self, samba, device=None, **options):
        self.device = device or samba.SambaDevice(**dict(DEVICE, **options))

    def __enter__(self):
        self.device.attach()
        return self.device

    def __exit__(self, *exception):
        # The emulator stops without reading what is pending, such as the K# a command wrote just
        # before it exited: wait until it has read everything, for 2 s at most.
        deadline = time.monotonic() + 2
        while time.monotonic() < deadline and select.select([self.device.master], [], [], 0)[0]:
            time.sleep(0.01)
        self.device.stop()


class Context:
    def __init__(self, samba, nanoflash, bossac, directory):
        self.samba = samba
        self.nanoflash = nanoflash
        self.bossac = bossac
        self.directory = directory

    def emulator(self, **options):
        return Emulator(self.samba, **options)

    def samd21(self, **options):
        return Emulator(self.samba, device=samd21_class(self.samba)(**options))

    def read(self, device, board, output, *extra):
        """Read with nanoflash from `device`; returns the exit code and the document."""
        code, text, errors = run(
            [
                self.nanoflash,
                "read",
                "--board",
                str(board),
                "--port",
                device.port,
                "--output",
                str(output),
                "--json",
            ]
            + list(extra)
        )
        try:
            document = json.loads(text)
        except ValueError:
            raise Failure(
                "nanoflash exited with %d without a JSON document: %s%s" % (code, text, errors)
            )
        return code, document

    def flash(self, device, board, *extra):
        """Flash `board` with nanoflash on `device`; returns the exit code and the document."""
        code, output, errors = run(
            [self.nanoflash, "flash", "--board", str(board), "--port", device.port, "--json"]
            + list(extra)
        )
        try:
            document = json.loads(output)
        except ValueError:
            raise Failure(
                "nanoflash exited with %d without a JSON document: %s%s" % (code, output, errors)
            )
        return code, document

    def manifest(self, name, offset, path):
        manifest = self.directory / name
        manifest.write_text(MANIFEST.format(offset=offset, path=path))
        return manifest


def exits(code, expected, document):
    check(
        code == expected,
        "exit code %d, expected %d: %s" % (code, expected, json.dumps(document)),
    )


def error_kind(document):
    errors = document.get("errors") or [{}]
    return errors[0].get("kind")


def blank(memory, start, end):
    return all(byte == 0xFF for byte in memory[start:end])


def first_difference(left, right):
    for index, (a, b) in enumerate(zip(left, right)):
        if a != b:
            return "0x%x: 0x%02x against 0x%02x" % (index, a, b)
    return "different lengths"


def nanoflash(context):
    application = APPLICATION.read_bytes()
    end = APPLICATION_START + len(application)
    with context.emulator() as device:
        code, document = context.flash(
            device, BOARD, "--record", str(context.directory / "nano33ble.transcript")
        )
    exits(code, 0, document)
    check((document.get("report") or {}).get("verified") is True, "the report is not verified")
    memory = device.memory
    check(memory[APPLICATION_START:end] == application, "the flash does not hold application.bin")
    check(
        blank(memory, 0, APPLICATION_START) and blank(memory, end, len(memory)),
        "the flash outside application.bin is not 0xFF",
    )
    events = device.events
    check(events[:1] == ["chip-erase:0x0"], "the first event is not chip-erase:0x0: %s" % events)
    check(events[-1:] == ["reset"], "the last event is not reset: %s" % events)


def same_flash_as_bossac(context):
    # Not a multiple of the 4 KiB page, with a different byte pattern in every page.
    image = bytes((i * 7 + i // 4096) % 256 for i in range(154600))
    sketch = context.directory / "sketch.bin"
    sketch.write_bytes(image)
    manifest = context.manifest("sketch.toml", APPLICATION_START, "sketch.bin")
    with context.emulator() as device:
        code, document = context.flash(device, manifest)
    exits(code, 0, document)
    ours = bytes(device.memory)
    with context.emulator() as device:
        # The flags of nanoglia's bossac command line, without -d.
        code, output, errors = run(
            [
                context.bossac,
                "--port=%s" % device.port,
                "-U",
                "-i",
                "-e",
                "-w",
                "-v",
                str(sketch),
                "-R",
            ]
        )
    check(code == 0, "bossac exited with %d: %s%s" % (code, output, errors))
    theirs = bytes(device.memory)
    end = APPLICATION_START + len(image)
    page_end = -(-end // PAGE) * PAGE
    check(ours[APPLICATION_START:end] == image, "nanoflash did not write the image")
    check(
        ours[APPLICATION_START:end] == theirs[APPLICATION_START:end],
        "the images differ at %s"
        % first_difference(ours[APPLICATION_START:end], theirs[APPLICATION_START:end]),
    )
    # The last page is padded: with 0xFF by nanoflash, with 0x00 by bossac.
    check(blank(ours, end, page_end), "nanoflash did not pad the last page with 0xFF")
    check(
        all(byte == 0 for byte in theirs[end:page_end]),
        "bossac did not pad the last page with 0x00",
    )
    check(
        ours[:APPLICATION_START] == theirs[:APPLICATION_START]
        and ours[page_end:] == theirs[page_end:],
        "the flash outside the image differs",
    )


def crc_mismatch(context):
    with context.emulator(corrupt_at=APPLICATION_START + 5000) as device:
        code, document = context.flash(device, BOARD)
    exits(code, 3, document)
    check(
        error_kind(document) == "verification-failed",
        "the error is %s, not verification-failed" % error_kind(document),
    )
    check(device.events[-1:] == ["reset"], "the last event is not reset: %s" % device.events)


def no_bootloader(context):
    with context.emulator(silent=True) as device:
        code, document = context.flash(device, BOARD)
    exits(code, 2, document)
    check(
        error_kind(document) == "no-bootloader",
        "the error is %s, not no-bootloader" % error_kind(document),
    )
    check(
        not any(event.startswith("write:") for event in device.events),
        "the emulator saw a write: %s" % device.events,
    )


def below_the_application(context):
    manifest = context.manifest("below.toml", 0x0, APPLICATION)
    with context.emulator() as device:
        code, document = context.flash(device, manifest)
    exits(code, 1, document)
    check(
        error_kind(document) == "below-writable-flash",
        "the error is %s, not below-writable-flash" % error_kind(document),
    )
    check(
        not any(event.startswith(("chip-erase", "write:")) for event in device.events),
        "the emulator saw an erase or a write: %s" % device.events,
    )


def read_a_samd21(context):
    # The whole flash, which holds the bootloader below 0x2000 too.
    output = context.directory / "samd21.bin"
    output.unlink(missing_ok=True)
    with context.samd21() as device:
        code, document = context.read(device, SAMD21_BOARD, output)
    exits(code, 0, document)
    report = document.get("report") or {}
    check(
        (report.get("offset"), report.get("size")) == (0, SAMD21_FLASH_SIZE),
        "the report does not say the whole flash: %s" % report,
    )
    check(output.read_bytes() == bytes(device.memory), "the file is not the flash")
    reads = [event for event in device.events if event.startswith("read:")]
    check(
        all(int(event.split(":")[2]) <= SAMD21_READ_LIMIT for event in reads),
        "a read asked for more than %d bytes: %s" % (SAMD21_READ_LIMIT, reads[:3]),
    )
    check(device.events[-1:] == ["reset"], "the last event is not reset: %s" % device.events[-3:])
    # A range that crosses the end of the bootloader, as it is in the recorded transcript.
    small = context.directory / "samd21-range.bin"
    small.unlink(missing_ok=True)
    with context.samd21() as device:
        code, document = context.read(
            device,
            SAMD21_BOARD,
            small,
            "--address",
            "0x1fc0",
            "--size",
            "0x100",
            "--record",
            str(context.directory / "samd21-read.transcript"),
        )
    exits(code, 0, document)
    check(small.read_bytes() == bytes(device.memory[0x1FC0:0x20C0]), "the range differs")


def read_checks_what_it_reads(context):
    # The bootloader hands over a changed byte: the CRC-16 it computes over the flash disagrees,
    # and no file is left behind.
    output = context.directory / "samd21-corrupt.bin"
    output.unlink(missing_ok=True)
    with context.samd21(corrupt_read_at=0x3000) as device:
        code, document = context.read(device, SAMD21_BOARD, output)
    exits(code, 3, document)
    check(
        error_kind(document) == "read-checksum-mismatch",
        "the error is %s, not read-checksum-mismatch" % error_kind(document),
    )
    check(not output.exists(), "a file was left behind")
    left = [path.name for path in context.directory.glob(".tmp*")]
    check(not left, "temporary files were left behind: %s" % left)
    check(device.events[-1:] == ["reset"], "the board was not reset: %s" % device.events[-3:])


def read_is_refused_before_connecting(context):
    # The board of the manifest has the chip whose bootloader has no read command: the refusal
    # comes before the connection, so the device sees nothing.
    output = context.directory / "refused-early.bin"
    output.unlink(missing_ok=True)
    with context.emulator() as device:
        code, document = context.read(device, BOARD, output)
    exits(code, 1, document)
    check(
        error_kind(document) == "read-not-supported",
        "the error is %s, not read-not-supported" % error_kind(document),
    )
    check(not output.exists(), "a file was left behind")
    check(not device.trace, "the emulator saw commands: %s" % device.trace)
    check(not device.events, "the emulator saw events: %s" % device.events)


def read_is_refused_on_the_nrf52840(context):
    # The bootloader of the Nano 33 BLE has no read command: when the manifest cannot tell the
    # chip beforehand, the board connects, nothing is asked of the bootloader, and the board is
    # reset into its application.
    output = context.directory / "nano33ble-read.bin"
    output.unlink(missing_ok=True)
    with context.emulator() as device:
        code, document = context.read(
            device,
            PAIR_BOARD,
            output,
            "--record",
            str(context.directory / "nano33ble-read.transcript"),
        )
    exits(code, 1, document)
    check(
        error_kind(document) == "read-not-supported",
        "the error is %s, not read-not-supported" % error_kind(document),
    )
    check(not output.exists(), "a file was left behind")
    check(
        not any(command.startswith("R") for command in device.trace),
        "the emulator saw an R: %s" % device.trace,
    )
    check(device.events[-1:] == ["reset"], "the board was not reset: %s" % device.events)


def read_keeps_an_existing_file(context):
    # Nothing is sent to the device when the output exists and --force is missing.
    output = context.directory / "existing.bin"
    output.write_bytes(b"keep me")
    with context.samd21() as device:
        code, document = context.read(device, SAMD21_BOARD, output)
    exits(code, 1, document)
    check(output.read_bytes() == b"keep me", "the file was replaced")
    check(device.trace == [], "the device was used: %s" % device.trace)


SCENARIOS = [
    ("nanoflash", nanoflash),
    ("same-flash-as-bossac", same_flash_as_bossac),
    ("crc-mismatch", crc_mismatch),
    ("no-bootloader", no_bootloader),
    ("below-the-application", below_the_application),
    ("read-a-samd21", read_a_samd21),
    ("read-checks-what-it-reads", read_checks_what_it_reads),
    ("read-is-refused-before-connecting", read_is_refused_before_connecting),
    ("read-is-refused-on-the-nrf52840", read_is_refused_on_the_nrf52840),
    ("read-keeps-an-existing-file", read_keeps_an_existing_file),
]


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--bossa", required=True, type=Path, help="the BOSSA checkout")
    parser.add_argument("--nanoflash", required=True, type=Path, help="the nanoflash binary")
    parser.add_argument("--directory", required=True, type=Path, help="where files are written")
    arguments = parser.parse_args()

    sys.path.insert(0, str((arguments.bossa / "tests").resolve()))
    import samba

    arguments.directory.mkdir(parents=True, exist_ok=True)
    context = Context(
        samba,
        str(arguments.nanoflash.resolve()),
        str((arguments.bossa / "bin/bossac").resolve()),
        arguments.directory.resolve(),
    )
    failed = False
    for name, scenario in SCENARIOS:
        try:
            scenario(context)
        except Failure as failure:
            print("%s FAILED: %s" % (name, failure), flush=True)
            failed = True
        else:
            print("%s ok" % name, flush=True)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
