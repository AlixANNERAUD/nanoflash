# Errors and warnings

Every failure of the library has a *kind* and a *class*. The command prints the message, with its hint when it
has one, and `--json` gives the kind and the fields. The browser package throws a
`NanoflashError` with the same `kind`, its `errorClass`, the `message` and the fields in
`details`. Every message names the partitions and the addresses involved, in `0x` hexadecimal.

## Classes

The class tells who can fix the error. It also gives the exit code of the command.

| Class | Who acts | Exit code |
| --- | --- | --- |
| `input` | Fix the options, the manifest, the layout or the images. | 1 |
| `device` | Check the device, its connection or its bootloader. | 2 |
| `verification` | The flash does not hold what was written. | 3 |
| `interrupted` | A signal (Ctrl-C) stopped `read`. Its kind is `interrupted` too, and it has no other field than `message`. | 6 |

The exit codes 4 and 5 are not error classes. A run of `monitor` or `run` with end conditions gives them, and 6, for its result. See [End conditions](command-line.md#end-conditions).

## Error kinds

### Input

| Kind | Meaning |
| --- | --- |
| `unsupported-reset` | The reset sequence does not apply to the protocol. |
| `invalid-expected-partition-table` | The expected partition table cannot be used: the protocol has no partition table; the bytes are no whole table, longer than 4 KiB, not a multiple of four bytes, or at an offset that is not a multiple of `0x1000`; an image, an erase entry or `--erase-all` writes or erases its sector; or the table that the layout generates is another one. It has the field `reason`. Nothing was erased or written. |
| `out-of-range` | A value does not fit what the protocol can carry. |
| `manifest` | The manifest could not be read. |
| `layout` | The layout of a board has errors. |
| `layout-file` | The layout file of a board could not be read or parsed. |
| `table` | The partition table cannot be written for the layout. |
| `image-source` | An image file could not be read. |
| `checksum-mismatch` | An image does not have the SHA-256 digest that the manifest gives. |
| `image-rejected` | The verifier of the caller refused an image. |
| `intel-hex` | An Intel HEX image is invalid. |
| `misplaced-intel-hex` | A valid Intel HEX image does not start where it is written. Its addresses are those of the memory map: the base address of the flash plus the offset that it is written at. |
| `elf-not-enabled` | An image is an ELF file, and this build of nanoflash does not read ELF files (the `elf` feature). |
| `elf` | An ELF image cannot be flashed. |
| `misplaced-elf` | A valid ELF image does not start where it is written. |
| `application-image` | The image source could not build the Espressif application image of an ELF file. |
| `elf-not-an-application` | An ELF image is written where the Espressif bootloader does not boot an application from: a partition that is not a `firmware` or `update` partition, or an offset that starts no partition of the layout. |
| `misaligned-application-image` | The Espressif application image of an ELF file is written at an offset that is not a multiple of `0x10000`, or below `0x10000`. |
| `dfu` | The USB DFU session cannot go on or a layout does not suit a DfuSe device. The `message` has the cause, with the addresses and the DfuSe status. Its class is `input` for what nanoflash refuses before it erases (an image that does not start on a page, a partition that starts in the page that an image erases, a board that has another protocol) and `device` for the device (a stall, a status error, a device that does not appear again after a detach, a read protection). |
| `stm32-serial` | The session with the serial bootloader of an STM32 cannot go on or a plan does not suit the chip. The `message` has the cause, with the addresses. Its class is `input` for what nanoflash refuses before it erases (a layout whose flash is not at `0x08000000`, an image that does not start on a page, two images in one page, a partition that starts in the last page of an image, a range after the end of the flash), `device` for the device (no bootloader, a refused command, read protection, a page that is not blank after its erase) and `verification` for a byte that does not read back as written. |
| `picoboot` | The PICOBOOT session cannot go on or a plan does not suit the RP2040 or the RP2350. The `message` has the cause, with the addresses and the status of the boot ROM. Its class is `input` for what nanoflash refuses before it erases (a layout whose flash is not at `0x10000000`, an image that does not start on a sector of 4 KiB, a partition that starts in the last sector of an image, a range after the end of the flash that PICOBOOT can use, a flash chip that repeats itself before the end of the plan) and `device` for the device (a status such as `PICOBOOT_NOT_PERMITTED`, a command that does not end, a device without the PICOBOOT interface, an unknown boot ROM). |
| `flip` | The FLIP v1 session cannot go on or a plan does not suit the ATmega16U2. The `message` has the cause, with the addresses and status. Its class is `input` for what nanoflash refuses before it erases (an image that does not start at 0, an image or erase entry that reaches the bootloader at `0x3000`, an erase entry that is not the full 12 KiB application region, a partition in the application region that no image writes, an unsupported reset) and `device` for the device (a stall, a status error, read protection, a start that does not leave the bootloader). |
| `not-usb-protocol` | The device is a USB device, and the board of the manifest has a protocol that uses a serial port. It has the fields `board` and `protocol`. |
| `uf2` | A UF2 file cannot be built or written. The `message` has the cause, with the addresses. Its class is `input` for a plan that nanoflash refuses (a chip without a family, `--erase-all`, an image outside the blocks) and `device` for the drive (none found, several, a write that fails while the drive is there, a drive that stays after the copy). |
| `image-needs-layout` | An image goes to a partition and the board has no layout. |
| `unknown-partition` | An image or an erase entry names a partition that the layout does not define. |
| `misaligned-image` | An image starts at an offset that the flash cannot erase from. |
| `overlapping-images` | Two images share flash sectors. |
| `image-too-large` | An image does not fit in its partition. |
| `partition-table-image-for-detected-flash` | An image replaces the partition table of a layout whose partitions grow or move with the flash of the chip. The table that nanoflash generates for the chip would be lost. |
| `fixed-offset-on-moving-partition` | An input tied to flash offsets (an image or an erase entry given by offset, an Intel HEX image, an ELF image decoded into flat segments) overlaps a partition that moves with the flash of the chip. |
| `image-outside-flash` | An image ends after the end of the flash. |
| `misaligned-erase` | An erase entry does not start and end on the erase unit of the flash. |
| `erase-outside-flash` | An erase entry ends after the end of the flash of the layout. |
| `outside-address-range` | An image or an erase entry ends beyond what the protocol can address. |
| `outside-detected-flash` | An image or an erase entry ends after the end of the flash that the chip reports. |
| `nothing-to-flash` | The board of the manifest lists no image and no erase entry. |
| `empty-image` | An image file has no byte. |
| `out-of-memory` | There is not enough memory for a buffer. |
| `unknown-board` | The requested board is not in the manifest. |
| `no-matching-board` | No board of the manifest suits the device. |
| `several-protocols` | The candidate boards speak several protocols. Give the board identifier. |
| `several-boards` | Several boards have the detected chip. |
| `board-required` | The manifest has several boards and none was chosen. |
| `protocol-required` | The protocol of the device cannot be told from its USB identity and none was given. |
| `protocol-not-enabled` | The protocol was not compiled in. |
| `unknown-flash-size` | The size of the flash is needed, and neither the layout nor the chip gave it. |
| `flash-size-needs-detect-layout` | A flash size was given for a board whose layout does not have `size = "detect"`. |
| `flash-too-small` | The flash of the chip is smaller than the layout. |
| `unknown-bootloader-device` | The USB identity that the bootloader of a device shows is unknown, so the device cannot be opened again after the reset. |
| `below-writable-flash` | An image or an erase entry starts in the flash that the bootloader protects. |
| `above-writable-flash` | An image or an erase entry ends in the flash that the bootloader occupies at the top of the flash. |
| `erase-short-of-flash-end` | An erase region stops before the end of flash, and the bootloader only erases from an offset to the end of flash (SAMD21). |
| `image-below-written` | An image comes after an image written above it, and the bootloader erases from the start of an image to the end of flash before it writes it (SAMD21). |
| `page-out-of-erase-order` | A page would be programmed where the bootloader does not erase it first. The wiring bootloader of the Mega 2560 erases one page per page programmed, in order from `0x0`, wherever the programmed page goes. |
| `not-connected` | A backend was asked to erase, write, verify, read or reset before a successful `connect`. |
| `read-not-supported` | The protocol, the bootloader of the chip, or the mode of the chip (an Espressif chip in secure download mode) has no command that reads the flash. The message names the protocol, the partition when the read names one (`partition`, else `null`), the range when it is known (`range` is `null` for the whole flash, and for a partition that the layout does not place at fixed addresses) and what to use instead. `secure_download_mode` is `true` when the reason is the secure download mode of an Espressif chip. |
| `read-outside-flash` | A range to read ends after the end of the flash. |
| `read-partition` | `--partition` names a partition that the layout does not define, or the board has no layout. |
| `read-output` | The place that receives the bytes of a read refused them, for example a full disk. |

### Device

| Kind | Meaning |
| --- | --- |
| `transport` | The serial port or the USB device failed. |
| `no-response` | The board did not answer a command. |
| `no-sync` | The board answered no SYNC after any reset. |
| `not-in-download-mode` | The boot log shows that the chip started in another mode than download mode. |
| `rom` | The ROM loader refused a command. |
| `stub` | The flasher stub that runs on an Espressif chip refused a command. `code` is its status code (the high byte of the 16-bit response code of esp-flasher-stub, such as `0xc4` for a failed SPI operation). |
| `stub-still-runs` | An Espressif chip runs the flasher stub, which cannot restart the application, and the board has no reset lines to do it (the reset `none` or `custom`). After a complete read, this is the warning `reset-failed`. |
| `invalid-response` | The board answered a command with something that cannot be its answer. |
| `unknown-chip` | The chip could not be identified. |
| `unsupported-chip` | The chip was identified, and nanoflash does not support it. |
| `wrong-chip` | The chip found is not the one of the selected board. |
| `no-bootloader` | No bootloader answered: none appeared after the reset, or the port is not one. |
| `unsupported-bootloader` | The bootloader lacks the commands that nanoflash needs. |
| `wrong-partition-table` | The partition table on the chip is not the expected one. Nothing was erased or written. It has the field `offset`. |
| `partition-table-unreadable` | The partition table on the chip cannot be compared with the expected one: the ROM loader refuses or gives no digest, secure download mode, flash encryption, or a table past the end of the flash. A loader that does not answer in time gives `no-response` instead. Nothing was erased or written. It has the fields `offset` and `reason`. |

### Verification

| Kind | Meaning |
| --- | --- |
| `verification-failed` | The flash does not hold what was written (MD5 or CRC-16). |
| `read-back-differs` | The flash read back differs from what was written (AVR). |
| `read-checksum-mismatch` | Bytes that a read returned do not have the checksum that the bootloader computes over the same range: the CRC-16 of the SAMD21, or the MD5 digest of an Espressif chip, which nanoflash read again 3 times first. |

### Transport errors

A `transport` error (class `device`) carries the error of the serial port or of the USB device
in its `error` field:

| Kind | Meaning |
| --- | --- |
| `io` | The operating system or the browser reported an error. |
| `disconnected` | The device went away. |
| `not-found` | No device matches the filter. |
| `not-granted` | The browser has no permission for a device that matches the filter. |
| `stall` | A USB device answered a request with a stall. |
| `unsupported` | The host cannot send the request, and the same call fails again. This is not an error of the device. |
| `replay` | A replayed transcript diverged from what the host did (tests only). |

### Messages of a serial port

On the host, the message of a port that does not open tells the cause and the next action. The
kind of these transport errors is always `io`. The table also names the failures of an open port.

| Cause | Kind | The message tells you to |
| --- | --- | --- |
| Another program holds the port. | `io` | Close the serial monitor, the IDE or the service that holds it. |
| Your user may not open the port. | `io` | Join the group that owns the port, or add a udev rule (Linux). |
| The port does not exist. | `io` | Check the port name and the cable. |
| The device left during a transfer. | `disconnected` | Check the cable and the port. After an interrupted erase or write, the board may hold a partial image: flash it again. |
| The bootloader does not answer. | error kind `no-sync` or `no-response` | Check the cable, reset the board into its bootloader, then try again. |

A udev rule with `TAG+="uaccess"` works only in a file whose name sorts before
`73-seat-late.rules`, such as `/etc/udev/rules.d/50-nanoflash.rules`. It gives access to the user who
is logged in at the computer, not to a user who is connected through SSH.

Versions up to 0.3.4 reported a busy port as `disconnected`. On Windows, they also reported a port
that does not exist as `disconnected`.

The browser package gives a `transport` error the kind of the transport error inside it, such as
`not-granted` or `disconnected`.

### Session errors

The errors of `nanoflash::session` (feature `session`) are not `nanoflash::Error`, and they have
no class. Their `kind` is:

| Kind | Meaning |
| --- | --- |
| `pattern` | The text is not a valid regular expression, or it is too large. The error holds the pattern and the reason. |
| `timeout` | The time limit passed before the pattern matched. The error holds the pattern, the limit in milliseconds (`timeout_ms`) and the end of the received text that did not match (`received`, at most 512 bytes). |
| `disconnected` | The device left. The error holds the pattern that the session waited for (`waiting_for`, `null` for a write) and the received text. |
| `transport` | The port failed in another way. The error holds the `message` of the port. |
| `clock-stopped` | The clock did not move while the port returned from 1000 reads in a row with no data, or from 10000 reads in a row with data. |
| `out-of-memory` | The buffer of received text cannot grow. The error holds the number of `bytes` that it asked for. |

### Browser package only

| Kind | Class | Meaning |
| --- | --- | --- |
| `no-port-chosen` | input | The user closed the port chooser. |
| `port-request-refused` | input | The browser did not show the port chooser. A page in an iframe needs `allow="serial"`, and a permissions policy may block Web Serial. |
| `no-device-chosen` | input | The user closed the USB device chooser. |
| `device-request-refused` | input | The browser did not show the USB device chooser. A page in an iframe needs `allow="usb"`, and a permissions policy may block WebUSB. |
| `unsupported-browser` | input | The browser has no Web Serial or no WebUSB, whichever the board needs. |
| `transport-required` | input | The manifest has boards that use a serial port and boards that use a USB device, and the call gave no `boardIdentifier`, `port` or `device`. `<nanoflash-button>` gives it when it loads such a manifest. |
| `module-broken` | device | A WebAssembly module trapped. Every later call that needs the module fails with the same error. Reload the page. |
| `invalid-argument` | input | An argument of a function does not parse or is not valid. Examples: a `flashSize` text of a layout function, `port` and `device` together, or a `baudRate` for a USB device. |
| `internal` | device | The module threw something that is not an error of the library. |

## Warnings

A warning does not stop the flash. The report lists the warnings of the image preparation, then
the warnings of a `detect` layout, then `erases-to-end`, then
`not-verified-in-secure-download-mode`.

| Kind | Meaning |
| --- | --- |
| `partition-table-differs` | An image of the manifest replaces the partition table that nanoflash generates from the layout, and differs from it. |
| `partition-table-not-checked` | An image of the manifest replaces the partition table, and the table could not be generated from the layout to compare with. |
| `not-verified-in-secure-download-mode` | The chip is in secure download mode, whose ROM loader refuses `SPI_FLASH_MD5`: what was written was not read back. |
| `erases-to-end` | The bootloader (SAMD21) erased from the lowest image, `from`, to the end of flash, `to`. `partitions` are those of the layout in that range that no image is written to. |
| `partitions-grew` | The chip has more flash than the minimum of a `detect` layout, and the partitions that grow with the flash are larger than on the minimum. On Espressif, the bootloader image must be built for this flash size or with flash size detection. |
| `partitions-moved` | The chip has more flash than the minimum of a `detect` layout, and the partitions that move with the flash start elsewhere than on the minimum. |
| `flash-size-not-detected` | The chip did not report its flash size: a `detect` layout stays resolved for its minimum. |
| `reset-failed` | A read, a DFU flash, a FLIP flash, a PICOBOOT flash or an STM32 serial flash is complete and its result is kept, and the board did not leave its bootloader: press its reset button, or for a FLIP board unplug the board and plug it in again. `read` gives it, and `flash` gives it for a board with the protocol `dfu`, `picoboot`, `flip` or `stm32-serial`. It also tells that an Espressif chip still runs the flasher stub, on a board without reset lines. |
| `not-verified-dfu` | The DFU device cannot send its flash back (it has no upload, or a DFU 1.1 device waits for a bus reset after the download), so what was written was not read back. |
| `not-verified-uf2` | A UF2 bootloader restarts after it takes the file, so nothing was read back: the drive that went away is the only sign that every block arrived. |
| `uf2-write-ended-with-error` | The flush of the file to a UF2 drive reported an error after every byte was written and the drive went away. The bootloader restarts when it has the last block, so the file counts as accepted. A cable that was pulled out during the flush looks the same, so check that the board runs the new firmware. Any other error of the write, such as a drive that left before or during the write, fails the flash. |
| `elf-segments-not-written` | An ELF image has loadable segments that are not part of the program memory of the chip (on AVR, the data, EEPROM, fuse and lock spaces from `0x800000`). They are not written. |

`layout check` also warns when a manifest image of the partition table differs from the generated
table.
