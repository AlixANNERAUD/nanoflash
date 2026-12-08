#!/bin/sh
# SPDX-License-Identifier: MIT OR Apache-2.0
# Flashes arduino/BOSSA's emulated Arduino SAM-BA bootloader (tests/samba.py) with nanoflash and
# with bossac, checks the flash and the errors (hardware/samba-emulator/emulate.py), reads the flash
# of an emulated SAMD21 bootloader, then replays the traffic nanoflash recorded.
# BOSSA is BSD-3-Clause: it is fetched at a pinned commit into target/ and only built and run as a
# test tool; none of its code is copied into nanoflash.
# Needs git, python3, make and a C++ compiler, on Linux or macOS (the emulator uses a
# pseudo-terminal).
set -eu

# The commit "Merge pull request #6 from arduino/add-tests" of https://github.com/arduino/BOSSA.
BOSSA_COMMIT=c4943bd19006b95b5c3c0ee54a10ec24accc33de

root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"

# SAMBA_EMULATOR_DIRECTORY overrides where BOSSA, the images and the transcript go.
directory=${SAMBA_EMULATOR_DIRECTORY:-target/samba-emulator}
mkdir -p "$directory"

# The commit of the BOSSA checkout, or nothing. --git-dir reads BOSSA's own repository only: a
# build cache can restore the directory with an incomplete .git, and git -C would then read the
# repository around it (nanoflash) and report its commit.
bossa_head() {
    # HEAD^{commit} also needs the commit object, not only the name of the commit in HEAD.
    git --git-dir="$directory/BOSSA/.git" rev-parse --verify --quiet 'HEAD^{commit}' 2>/dev/null || true
}

# Fetch BOSSA again when the checkout is missing, incomplete or at another commit, or when its
# files are missing.
if [ "$(bossa_head)" != "$BOSSA_COMMIT" ] || [ ! -f "$directory/BOSSA/src/WordCopyArm.cpp" ]; then
    rm -rf "$directory/BOSSA"
    mkdir "$directory/BOSSA"
    git -C "$directory/BOSSA" init -q
    git -C "$directory/BOSSA" fetch -q --depth 1 https://github.com/arduino/BOSSA "$BOSSA_COMMIT"
    git -C "$directory/BOSSA" checkout -q FETCH_HEAD
fi
head=$(bossa_head)
if [ "$head" != "$BOSSA_COMMIT" ]; then
    echo "$directory/BOSSA is at $head, not at $BOSSA_COMMIT: remove it and run again" >&2
    exit 1
fi

# The applet source is generated from its assembly with arm-none-eabi-as when the assembly looks
# newer, which a fresh checkout may make it; the checked-in source is enough. VERSION is set since
# a shallow fetch has no tag for git describe, and -Wno-error keeps a newer compiler's warnings
# from failing a tool nanoflash does not maintain. Without wxWidgets, make prints
# "wx-config: not found": only the graphical BOSSA needs it.
touch "$directory/BOSSA/src/WordCopyArm.cpp"
make -C "$directory/BOSSA" -j2 bossac VERSION=1.9.1-emulator CXXFLAGS=-Wno-error

cargo build --quiet -p nanoflash-cli
nanoflash=target/debug/nanoflash

rm -f "$directory/nano33ble.transcript"
python3 -I hardware/samba-emulator/emulate.py --bossa "$directory/BOSSA" \
    --nanoflash "$nanoflash" --directory "$directory"

# Recording and replaying must agree on the traffic of the emulated bootloader.
"$nanoflash" flash --board hardware/samba-emulator/nano33ble.toml \
    --replay "$directory/nano33ble.transcript"

# The reads replay too: the SAMD21 range gives the bytes it gave, and the Nano 33 BLE refuses.
"$nanoflash" read --board hardware/samba-emulator/samd21.toml \
    --replay "$directory/samd21-read.transcript" --address 0x1fc0 --size 0x100 --force \
    --output "$directory/samd21-replay.bin"
cmp "$directory/samd21-range.bin" "$directory/samd21-replay.bin"
if "$nanoflash" read --board hardware/samba-emulator/nano33ble.toml \
    --replay "$directory/nano33ble-read.transcript" --force \
    --output "$directory/nano33ble-replay.bin" 2>/dev/null; then
    echo "the replay of the read of the Nano 33 BLE did not fail" >&2
    exit 1
fi
echo "samba emulator: flashed with nanoflash and bossac, images identical, reads checked, transcripts replayed"
