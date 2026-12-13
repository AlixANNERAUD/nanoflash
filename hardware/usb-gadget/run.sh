#!/bin/sh
# SPDX-License-Identifier: MIT OR Apache-2.0
# Runs the nanoflash command against a software USB DFU device that the Linux kernel shows as a
# real USB device. The device is the DFU simulator of nanoflash-testing, served through FunctionFS
# by the program nanoflash-usb-gadget (crates/nanoflash-usb-gadget). The kernel modules dummy_hcd
# (a virtual host controller and device controller) connect it to the USB stack of the host, so
# the command reaches it through nusb, the descriptors, the control transfers, the detach and the
# new enumeration of the device, all in the real kernel.
#
# Usage: hardware/usb-gadget/run.sh
#
# The test needs root. Started as a normal user, the script builds the two programs as that user
# (so that no file of target/ belongs to root) and then runs itself again with sudo. Started with
# sudo, it builds them as the user who started sudo. Started as root without sudo, it needs the
# programs to exist: build them first, as your user:
#   cargo build -p nanoflash-cli -p nanoflash-usb-gadget
#
# What the script changes on the machine, and how it undoes it (also after a failure or a signal):
#   - loads the modules dummy_hcd, libcomposite and usb_f_fs, unless they are loaded; at the end it
#     unloads the ones that it loaded, each one with rmmod, so that a module that was loaded before
#     stays loaded (modprobe -r would also remove the dependencies that nothing uses),
#   - mounts configfs at /sys/kernel/config, unless it is mounted; at the end it unmounts it
#     if it mounted it,
#   - creates the gadget "nanoflash-dfu" in configfs and mounts FunctionFS below the work
#     directory, both removed when the gadget ends (the program makes them, and the script removes
#     what the program left),
#   - deletes and makes the work directory target/usb-gadget again, and writes below it. It
#     belongs to the user again at the end, unless a file system stays mounted below it. The path
#     is fixed: the script deletes it as root.
# The script refuses to run when another gadget uses the dummy device controller.
set -eu

# The path of the script with every link resolved, so that a link to the script, or a start from
# another directory, finds the same root.
script=$(readlink -f "$0")
root=$(cd "$(dirname "$script")/../.." && pwd -P)
cd "$root"

if [ "$(uname -s)" != Linux ]; then
    echo "USB gadgets exist only on Linux" >&2
    exit 1
fi

# /proc/mounts writes a space as \040 and a backslash as \134. The script compares the mount
# points that it made with paths, so it refuses a root path that has either character.
case $root in
*[[:space:]]* | *\\*)
    echo "the path $root has a space or a backslash: move the repository to another path" >&2
    exit 1
    ;;
esac

export CARGO_BUILD_JOBS=4

if [ "$(id -u)" -ne 0 ]; then
    cargo build --quiet -p nanoflash-cli -p nanoflash-usb-gadget
    echo "The test needs root once: it loads kernel modules, mounts FunctionFS and creates a" \
        "USB gadget."
    exec sudo "$script" "$@"
fi

nanoflash=$root/target/debug/nanoflash
gadget=$root/target/debug/nanoflash-usb-gadget
build_command="cargo build -p nanoflash-cli -p nanoflash-usb-gadget"

# Started with sudo: build as the user who started sudo, never as root, so that the programs
# are those of the sources. cargo does nothing when they are up to date.
if [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != root ]; then
    home=$(getent passwd "$SUDO_USER" | cut -d: -f6)
    # shellcheck disable=SC2016 # the script of `sh -c` expands its own arguments
    if ! runuser -u "$SUDO_USER" -- env "HOME=$home" \
        "PATH=$home/.local/share/mise/shims:$home/.cargo/bin:$PATH" \
        sh -c 'cd "$1" && cargo build --quiet -p nanoflash-cli -p nanoflash-usb-gadget' sh \
        "$root"; then
        echo "the build as $SUDO_USER failed. Build the programs as your user:" >&2
        echo "  $build_command" >&2
        exit 1
    fi
fi

# Started as root without sudo, the script cannot build as a user: it uses the programs that
# exist. cargo keeps the time of a program that it did not link again, so a comparison with the
# times of the sources cannot tell an old program.
for program in "$nanoflash" "$gadget"; do
    if [ ! -x "$program" ]; then
        echo "the program $program does not exist. Build it as your user:" >&2
        echo "  $build_command" >&2
        exit 1
    fi
done

configfs=/sys/kernel/config
work=$root/target/usb-gadget
gadget_name="nanoflash-dfu"
gadget_pid=
configfs_mounted=
modules_before=
failures=0
checks=0

ok() {
    checks=$((checks + 1))
    echo "PASS $1"
}

fail() {
    checks=$((checks + 1))
    failures=$((failures + 1))
    echo "FAIL $1" >&2
}

# check <description> <command...>: PASS when the command succeeds.
check() {
    description=$1
    shift
    if "$@"; then
        ok "$description"
    else
        fail "$description"
    fi
}

# lacks <pattern> <file>: the file has no line that matches the pattern (a basic regular
# expression).
lacks() {
    ! grep -q "$1" "$2"
}

# Undoes the gadget when the program left it: unbind, unmount FunctionFS, remove the directories.
remove_gadget() {
    directory=$configfs/usb_gadget/$gadget_name
    if [ -d "$directory" ]; then
        printf '\n' >"$directory/UDC" 2>/dev/null || true
    fi
    awk -v prefix="$work/" \
        '$3 == "functionfs" && index($2, prefix) == 1 { print $2 }' /proc/mounts |
        while read -r mount_point; do
            umount "$mount_point" 2>/dev/null || true
        done
    [ -d "$directory" ] || return 0
    rm -f "$directory/configs/c.1/ffs.dfu"
    rmdir "$directory"/configs/c.1/strings/* "$directory/configs/c.1" \
        "$directory/functions/ffs.dfu" \
        "$directory"/strings/* "$directory" 2>/dev/null || true
    if [ -d "$directory" ]; then
        echo "warning: $directory was not removed" >&2
    fi
}

# Ends the gadget program (the signal unbinds the gadget) and removes what it left.
stop_gadget() {
    if [ -n "$gadget_pid" ]; then
        kill -TERM "$gadget_pid" 2>/dev/null || true
        tenths=0
        while kill -0 "$gadget_pid" 2>/dev/null && [ "$tenths" -lt 100 ]; do
            tenths=$((tenths + 1))
            sleep 0.1
        done
        kill -KILL "$gadget_pid" 2>/dev/null || true
        wait "$gadget_pid" 2>/dev/null || true
        gadget_pid=
    fi
    remove_gadget
}

module_loaded() {
    lsmod | awk -v module="$1" 'NR > 1 && $1 == module { found = 1 } END { exit !found }'
}

cleanup() {
    status=$?
    # A failed step of the cleanup must not stop the steps after it.
    set +e
    # A second signal must not stop the cleanup: it waits up to 10 seconds for the gadget program.
    trap '' INT TERM HUP
    trap - EXIT
    stop_gadget
    for module in usb_f_fs libcomposite dummy_hcd; do
        if module_loaded "$module" && ! printf '%s\n' "$modules_before" | grep -qx "$module"; then
            rmmod "$module" 2>/dev/null || echo "warning: the module $module stays loaded" >&2
        fi
    done
    if [ -n "$configfs_mounted" ]; then
        umount "$configfs" 2>/dev/null || echo "warning: $configfs stays mounted" >&2
    fi
    # chown -R crosses mount points. While a FunctionFS stays mounted below the work directory,
    # the script does not change the owner of the directory.
    if [ -n "${SUDO_USER:-}" ] && [ -d "$work" ]; then
        if awk -v prefix="$work/" 'index($2, prefix) == 1 { found = 1 } END { exit !found }' \
            /proc/mounts; then
            echo "warning: a file system stays mounted below $work, so it stays owned by root" >&2
        else
            chown -R "$SUDO_USER" "$work" 2>/dev/null || true
        fi
    fi
    exit "$status"
}

# The modules that are loaded now stay loaded. The list is complete before the trap exists, so
# that the cleanup never unloads a module that it did not load.
modules_before=$(lsmod | awk 'NR > 1 { print $1 }')

trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP

# --- The machine -----------------------------------------------------------------------------

if ! mountpoint -q "$configfs"; then
    mount -t configfs none "$configfs"
    configfs_mounted=1
fi

# A gadget of an earlier run that did not end well: it has our name, so it is ours to remove.
remove_gadget

for module in dummy_hcd libcomposite usb_f_fs; do
    modprobe "$module"
done

# The device controller of dummy_hcd, and a check that nobody uses it.
udc=
tenths=0
while [ -z "$udc" ] && [ "$tenths" -lt 50 ]; do
    for candidate in /sys/class/udc/dummy_udc.*; do
        [ -e "$candidate" ] && udc=$(basename "$candidate") && break
    done
    [ -n "$udc" ] || { tenths=$((tenths + 1)); sleep 0.1; }
done
if [ -z "$udc" ]; then
    echo "the module dummy_hcd gave no device controller" >&2
    exit 1
fi
for other in "$configfs"/usb_gadget/*; do
    [ -d "$other" ] || continue
    if [ "$(tr -d '\n' <"$other/UDC" 2>/dev/null || true)" = "$udc" ]; then
        echo "the gadget $(basename "$other") uses $udc: stop it first" >&2
        exit 1
    fi
done
if [ -n "$(tr -d '\n' <"/sys/class/udc/$udc/function" 2>/dev/null || true)" ]; then
    echo "a driver (a legacy gadget or GadgetFS) uses $udc: stop it first" >&2
    exit 1
fi

# --- Helpers ---------------------------------------------------------------------------------

# usb_device <vendor> <product> <serial>: the directory in sysfs of the device on the bus.
# A function of sh has no local variables: the loop variable must not be one of the scenarios
# (such as device).
usb_device() {
    for candidate in /sys/bus/usb/devices/*; do
        [ -f "$candidate/idVendor" ] || continue
        if [ "$(cat "$candidate/idVendor")" = "$1" ] &&
            [ "$(cat "$candidate/idProduct")" = "$2" ] &&
            [ "$(cat "$candidate/serial" 2>/dev/null || true)" = "$3" ]; then
            echo "$candidate"
            return 0
        fi
    done
    return 1
}

# alternate_settings <device directory>: the number of alternate settings of the interface 0.
# sysfs has no file for it, so this counts the interface descriptors (type 4) of the interface 0
# in the descriptors that the kernel read from the device.
alternate_settings() {
    od -An -v -tu1 "$1/descriptors" | awk '
        { for (field = 1; field <= NF; field++) bytes[count++] = $field }
        END {
            at = 0
            while (at < count && bytes[at] > 0) {
                if (bytes[at + 1] == 4 && bytes[at + 2] == 0) settings++
                at += bytes[at]
            }
            print settings + 0
        }'
}

# wait_for_usb <vendor> <product> <serial>: waits up to 15 seconds for the device.
wait_for_usb() {
    tenths=0
    until usb_device "$1" "$2" "$3" >/dev/null; do
        tenths=$((tenths + 1))
        [ "$tenths" -le 150 ] || return 1
        sleep 0.1
    done
}

# wait_for_file <path>: waits up to 15 seconds for a file.
wait_for_file() {
    tenths=0
    until [ -s "$1" ]; do
        tenths=$((tenths + 1))
        [ "$tenths" -le 150 ] || return 1
        sleep 0.1
    done
}

# start_gadget <directory> <arguments...>: starts the program and waits for "gadget: ready".
start_gadget() {
    directory=$1
    shift
    mkdir -p "$directory"
    "$gadget" --directory "$directory" --udc "$udc" --configfs "$configfs" "$@" \
        >"$directory/gadget.log" 2>&1 &
    gadget_pid=$!
    tenths=0
    until grep -q '^gadget: ready' "$directory/gadget.log"; do
        tenths=$((tenths + 1))
        if [ "$tenths" -gt 100 ] || ! kill -0 "$gadget_pid" 2>/dev/null; then
            echo "the gadget program did not start:" >&2
            cat "$directory/gadget.log" >&2
            return 1
        fi
        sleep 0.1
    done
}

# nanoflash_run <log> <arguments...>: runs the command, and keeps its output.
nanoflash_run() {
    log=$1
    shift
    # --foreground keeps the command in the process group of the terminal: a Ctrl-C reaches it at
    # once. -k 10 kills a command that ignores the termination signal.
    timeout --foreground -k 10 120 "$nanoflash" "$@" >"$log" 2>&1
}

# pad <file> <size>: the file, then bytes 0xFF up to <size> bytes, on the standard output.
pad() {
    size=$(wc -c <"$1")
    cat "$1"
    head -c $(($2 - size)) /dev/zero | tr '\000' '\377'
}

# show <file>: prints a log after a failed step.
show() {
    echo "--- $1" >&2
    cat "$1" >&2
}

# The program has written the files of a session when the device left.
session_files() {
    wait_for_file "$1/operations-$2.txt"
}

# --- The files of the test --------------------------------------------------------------------

rm -rf --one-file-system "$work"
mkdir -p "$work"
cp hardware/usb-gadget/stm32f411.toml hardware/usb-gadget/stm32f411-runtime.toml \
    hardware/usb-gadget/dfu-1-1.toml "$work/"
cp examples/dfu-boards/weact-black-pill-f411.layout.toml "$work/stm32f411.layout.toml"
head -c 200000 /dev/urandom >"$work/image-a.bin"
head -c 50000 /dev/urandom >"$work/image-b.bin"
head -c 4000 /dev/urandom >"$work/image-c.bin"
# The flash of the STM32F411 is 512 KiB and the partition "application" is the first 384 KiB. A
# memory that was erased holds 0xFF.
pad "$work/image-a.bin" 524288 >"$work/expected-a.bin"
pad "$work/image-a.bin" 393216 >"$work/expected-a-partition.bin"
pad "$work/image-b.bin" 524288 >"$work/expected-b.bin"
pad "$work/image-c.bin" 16384 >"$work/expected-c.bin"

stm32_serial=377A35643238

echo "== The device controller is $udc; the work directory is $work"

# --- Scenario 1: an STM32F411 in the DFU mode -------------------------------------------------

echo "== STM32F411 in the DFU mode: detect, flash, read back, flash again with --erase-all"
dir=$work/dfu-mode
board=$work/stm32f411.toml
device=0483:df11:$stm32_serial
if start_gadget "$dir" --replug && wait_for_usb 0483 df11 "$stm32_serial"; then
    usb_directory=$(usb_device 0483 df11 "$stm32_serial")
    interface=$usb_directory:1.0
    triple=$(cat "$interface/bInterfaceClass" "$interface/bInterfaceSubClass" \
        "$interface/bInterfaceProtocol" | tr '\n' ' ')
    check "the kernel shows the interface 0xFE/0x01/0x02" test "$triple" = "fe 01 02 "
    check "the kernel shows four alternate settings" \
        test "$(alternate_settings "$usb_directory")" = 4

    if nanoflash_run "$dir/detect.log" detect --usb-device "$device"; then
        check "detect names the protocol dfu" grep -q 'protocol dfu' "$dir/detect.log"
        check "detect names the flash of 512 KiB" grep -q 'flash 512 KiB' "$dir/detect.log"
    else
        fail "detect"
        show "$dir/detect.log"
    fi

    cp "$work/image-a.bin" "$work/image.bin"
    if nanoflash_run "$dir/flash-a.log" flash --board "$board" --usb-device "$device"; then
        ok "flash of an image of 200000 bytes"
        check "the flash reports that it verified the image" grep -q '^verified' "$dir/flash-a.log"
    else
        fail "flash of an image of 200000 bytes"
        show "$dir/flash-a.log"
    fi
    if session_files "$dir" 1; then
        check "the device holds the image, and 0xFF elsewhere" \
            cmp -s "$dir/flash-1.bin" "$work/expected-a.bin"
        check "the device saw a leave command" grep -q '^Leave' "$dir/operations-1.txt"
        check "the device saw no mass erase and no read unprotect" \
            lacks 'MassErase\|ReadUnprotect' "$dir/operations-1.txt"
    else
        fail "the device left after the flash"
        show "$dir/gadget.log"
    fi

    # The device appears again with the flash that it holds.
    if wait_for_usb 0483 df11 "$stm32_serial"; then
        if nanoflash_run "$dir/read.log" read --board "$board" --usb-device "$device" \
            --partition application --output "$work/read.bin"; then
            check "read of the partition gives what the flash wrote" \
                cmp -s "$work/read.bin" "$work/expected-a-partition.bin"
        else
            fail "read of the partition"
            show "$dir/read.log"
        fi
        session_files "$dir" 2 || true
    else
        fail "the device appeared again after the flash"
    fi

    if wait_for_usb 0483 df11 "$stm32_serial"; then
        cp "$work/image-b.bin" "$work/image.bin"
        if nanoflash_run "$dir/flash-b.log" flash --board "$board" --usb-device "$device" \
            --erase-all; then
            ok "flash of an image of 50000 bytes with --erase-all"
        else
            fail "flash of an image of 50000 bytes with --erase-all"
            show "$dir/flash-b.log"
        fi
        if session_files "$dir" 3; then
            check "the device holds the second image, and 0xFF elsewhere" \
                cmp -s "$dir/flash-3.bin" "$work/expected-b.bin"
        else
            fail "the device left after the second flash"
        fi
    else
        fail "the device appeared again after the read"
    fi
else
    fail "the device in the DFU mode appeared on the bus"
    show "$dir/gadget.log"
fi
stop_gadget

# --- Scenario 2: an application with a DFU run-time interface that detaches itself -----------

echo "== STM32F411 as an application: DFU_DETACH, the device appears again by itself"
dir=$work/runtime
board=$work/stm32f411-runtime.toml
device=0483:5740:$stm32_serial
if start_gadget "$dir" --runtime --replug && wait_for_usb 0483 5740 "$stm32_serial"; then
    interface=$(usb_device 0483 5740 "$stm32_serial"):1.0
    triple=$(cat "$interface/bInterfaceClass" "$interface/bInterfaceSubClass" \
        "$interface/bInterfaceProtocol" | tr '\n' ' ')
    check "the kernel shows the interface 0xFE/0x01/0x01" test "$triple" = "fe 01 01 "
    cp "$work/image-a.bin" "$work/image.bin"
    if nanoflash_run "$dir/flash.log" flash --board "$board" --usb-device "$device"; then
        ok "flash through a detach"
    else
        fail "flash through a detach"
        show "$dir/flash.log"
        show "$dir/gadget.log"
    fi
    if session_files "$dir" 1; then
        check "the device holds the image" cmp -s "$dir/flash-1.bin" "$work/expected-a.bin"
        check "the device saw a detach request" grep -q '^Detach' "$dir/operations-1.txt"
        check "the host did not reset the bus of a device that detaches itself" \
            lacks '^Reset$' "$dir/operations-1.txt"
    else
        fail "the device left after the flash"
        show "$dir/gadget.log"
    fi
else
    fail "the application appeared on the bus"
    show "$dir/gadget.log"
fi
stop_gadget

# --- Scenario 3: an application that needs a bus reset after the detach ------------------------

echo "== STM32F411 as an application without bitWillDetach: DFU_DETACH, then a reset of the bus"
dir=$work/runtime-reset
board=$work/stm32f411-runtime.toml
device=0483:5740:$stm32_serial
if start_gadget "$dir" --runtime --without-will-detach --replug &&
    wait_for_usb 0483 5740 "$stm32_serial"; then
    cp "$work/image-a.bin" "$work/image.bin"
    if nanoflash_run "$dir/flash.log" flash --board "$board" --usb-device "$device"; then
        ok "flash through a detach and a reset of the bus"
    else
        fail "flash through a detach and a reset of the bus"
        show "$dir/flash.log"
        show "$dir/gadget.log"
    fi
    if session_files "$dir" 1; then
        check "the device holds the image" cmp -s "$dir/flash-1.bin" "$work/expected-a.bin"
        check "the device saw a detach request" grep -q '^Detach' "$dir/operations-1.txt"
        check "the device saw a reset of the bus" grep -q '^Reset$' "$dir/operations-1.txt"
    else
        fail "the device left after the flash"
        show "$dir/gadget.log"
    fi
else
    fail "the application appeared on the bus"
    show "$dir/gadget.log"
fi
stop_gadget

# --- Scenario 4: a plain DFU 1.1 device --------------------------------------------------------

echo "== DFU 1.1 device: one image at offset 0, read back by the verify, reset of the bus"
dir=$work/dfu-1-1
board=$work/dfu-1-1.toml
device=1209:0002:SIM0001
if start_gadget "$dir" --configuration dfu-1-1 --replug && wait_for_usb 1209 0002 SIM0001; then
    cp "$work/image-c.bin" "$work/image.bin"
    if nanoflash_run "$dir/flash.log" flash --board "$board" --usb-device "$device"; then
        ok "flash of an image of 4000 bytes to a DFU 1.1 device"
        check "the flash reports that it verified the image" grep -q '^verified' "$dir/flash.log"
    else
        fail "flash of an image of 4000 bytes to a DFU 1.1 device"
        show "$dir/flash.log"
        show "$dir/gadget.log"
    fi
    if session_files "$dir" 1; then
        check "the device holds the image" cmp -s "$dir/flash-1.bin" "$work/expected-c.bin"
    else
        fail "the device left after the flash"
        show "$dir/gadget.log"
    fi
else
    fail "the DFU 1.1 device appeared on the bus"
    show "$dir/gadget.log"
fi
stop_gadget

# --- Result ------------------------------------------------------------------------------------

echo
if [ "$failures" -eq 0 ]; then
    echo "PASS: all $checks checks passed"
else
    echo "FAIL: $failures of $checks checks failed" >&2
    exit 1
fi
