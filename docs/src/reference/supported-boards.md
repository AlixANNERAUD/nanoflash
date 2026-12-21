# Supported boards and protocols

nanoflash flashes these chips natively and in the browser. Each protocol is one backend and, in the
browser, one WebAssembly module (the four AVR protocols share the `avr` module).
[Hardware validation](hardware-validation.md) tells how far each protocol and board is proven.

## Summary

| Protocol (`protocol =`) | Chips (`chip =`) | Boards | Verify | Images |
| --- | --- | --- | --- | --- |
| `espressif` | `esp32`, `esp32-s2`, `esp32-s3`, `esp32-c2`, `esp32-c3`, `esp32-c5`, `esp32-c6`, `esp32-h2`, `esp32-p4` | Any board with an Espressif chip, through its ROM loader | MD5 | Binary, Intel HEX, ELF (application image) |
| `samba` | `nrf52840` | Arduino Nano 33 BLE | CRC-16 (`Z`) | Binary, Intel HEX, ELF |
| `samba` | `samd21g18a`, `samd21j18a`, `samd21e18a` | Arduino SAMD21 boards, such as the MKR WiFi 1010 | CRC-16 (`Z`) | Binary, Intel HEX, ELF |
| `stk500v1` (alias `arduino`) | `atmega328p` | Arduino Uno, Nano, Pro Mini (Optiboot, ATmegaBOOT) | Read-back | Binary, Intel HEX, ELF |
| `stk500v2` (alias `wiring`) | `atmega2560` | Arduino Mega 2560 (the wiring bootloader) | Read-back | Binary, Intel HEX, ELF |
| `avr109` | `atmega32u4` | Arduino Leonardo, Micro, Pro Micro (Caterina) | Read-back | Binary, Intel HEX, ELF |
| `dfu` | `stm32f411` and the other chips whose system bootloader speaks DfuSe (the chip name is the one of the manifest: DFU does not tell it) | STM32 boards in the DFU mode, such as the WeAct Black Pill F411. Command line and browser (WebUSB) | Read-back, when the device can upload | Binary, Intel HEX, ELF |
| `jtag2updi` | `atmega4809` | Arduino Nano Every | Read-back | Binary, Intel HEX, ELF |
| `stm32-serial` | `stm32f100`, `stm32f101`, `stm32f102`, `stm32f103`, `stm32f105`, `stm32f107`, `stm32f401`, `stm32f405`, `stm32f407`, `stm32f410`, `stm32f411`, `stm32f412`, `stm32f413`, `stm32f415`, `stm32f417`, `stm32f423`, `stm32f446`, or a part number that starts with one of them | STM32 boards behind a USB serial adapter, such as the Blue Pill. Command line and browser (Web Serial) | Read-back | Binary, Intel HEX, ELF |
| `picoboot` | `rp2040`, `rp2350` | Boards with an RP2040 or an RP2350 in BOOTSEL mode, such as the Raspberry Pi Pico and the Pico 2. Command line and browser (WebUSB) | Read-back | Binary, Intel HEX, ELF, UF2 |
| `flip` | `atmega16u2` | Arduino Mega 2560 Rev3 and other ATmega16U2 USB bridges in FLIP DFU mode. Command line and browser (WebUSB) | Read-back | Binary, Intel HEX, ELF |
| `uf2` | `rp2040`, `nrf52840`, `nrf52833`, `samd21`, `samd51`, `esp32-s2`, `esp32-s3`, `esp32-s31`, `esp32-p4`, or `uf2:0x<family>` | Boards with a UF2 bootloader: Raspberry Pi Pico, Adafruit Feather nRF52840, boards with an ESP32-S2, ESP32-S3, ESP32-S31 or ESP32-P4 that run TinyUF2 | None: accepted, not verified | Binary, Intel HEX, ELF, UF2 |

The browser package reads binary and Intel HEX images: its WebAssembly modules do not have the
`elf` feature. Its `picoboot` and `uf2` modules also read UF2 images. The ESP8266 is not supported.
CMSIS-DAP (in the command only) and Nordic serial DFU are planned. The `stm32-serial` module uses Web Serial. The browser package flashes a
`dfu` board, a `picoboot` board and a `flip` board over WebUSB (modules `dfu`, `picoboot` and
`flip`), and reads no flash in the browser: the TypeScript API has no `read`.

## Espressif

- The board resets into its ROM loader through DTR and RTS (`espressif-classic`, through a UART
  bridge) or through the USB-Serial-JTAG peripheral (`espressif-usb-serial-jtag`, USB identity
  `303a:1001`).
- The default baud rate is 460800 through a UART bridge. USB-Serial-JTAG and the ESP32-C2 stay at
  115200 baud. When the caller asks for another rate on one of them, the flash goes on at 115200
  baud and nanoflash reports a note with the reason. The USB-Serial-JTAG peripheral has no baud
  rate. The ESP32-C2 ROM loader computes its rates for a 40 MHz crystal, which many boards replace
  with a 26 MHz one. A request for 115200 baud gives no note.
- Writes are compressed, except on the ESP32. Writes and erases use the ROM loader: it supports
  compressed writes and MD5. Only reads use a flasher stub (see the last item of this list).
- In secure download mode, the ROM refuses `SPI_FLASH_MD5`, so what was written is not read back
  (`not-verified-in-secure-download-mode`).
- An ELF image goes to a `firmware` or `update` partition at a multiple of `0x10000`. The command
  turns it into an application image with `espflash` 4.7. The library and the browser package
  refuse ELF images on Espressif.
- With a `detect` layout, build the bootloader for the flash size or with flash size detection.
- `nanoflash read` loads a flasher stub into the RAM of the chip and reads with the stub command
  `READ_FLASH`: packets of 4096 bytes, each one acknowledged, then a check of the whole command
  (at most 256 KiB) with the MD5 digest that the stub sends. A wrong digest makes nanoflash read
  the command again, up to 3 times. The stub changes the baud rate itself, after it started at
  115200 baud. The ESP32-P4 has no stub in nanoflash and reads through the ROM loader. If the stub
  does not start, nanoflash says so, resets the board and reads through the ROM loader (this needs
  a reset sequence with lines). An ESP32-S3 with secure boot also reads through the ROM loader: a
  bug of its ROM stops the stub. The option `--no-stub` always reads through the ROM loader: the
  command `READ_FLASH_SLOW`, 64 bytes at a time, with a
  check of every chunk of 64 KiB with `SPI_FLASH_MD5`. A read of 4 MiB takes about 3.4 minutes
  through the ROM loader at 460800 baud, and about 46 seconds through the stub at 921600 baud
  (computed, see [Back up the flash](../how-to/back-up-the-flash.md#speed)). A read is refused in
  secure download mode: the ROM refuses `MEM_BEGIN` and `SPI_FLASH_MD5`. The stub keeps running
  after a read, so the board needs a reset sequence to start the application again (see [Back up
  the flash](../how-to/back-up-the-flash.md)).

## USB DFU (STM32 system bootloader)

The system bootloader of an STM32 shows a USB device (`0483:df11`) that speaks DFU 1.1 with the
DfuSe extension of STMicroelectronics. The guide [Flash a DFU board](../how-to/flash-a-dfu-board.md)
has the steps.

- The device is a USB device, found by its USB identity. The functions are `flash_usb`, `read_usb`
  and `detect_usb` in the library, and `nanoflash flash`, `read` and `detect` call them for a board
  with the protocol `dfu` (`--usb-device`). `run` refuses such a board.
- The layout string of the memory (`@Internal Flash /0x08000000/04*016Kg,...`) tells the pages.
  The backend erases whole pages, one command for each page, and never the command that erases
  the whole chip. It erases the last page of an image whole.
- **Partitions and pages.** After the connection `flash` refuses a layout in which a partition
  starts after the end of an image and in the page that the backend erases for the end of that
  image. The error names both partitions and the page. `--erase-all` skips this check. A DFU 1.1
  device has no pages and no check.
- **Verify.** `DFU_UPLOAD` reads the flash back. A device that cannot upload, or a DFU 1.1 device
  that is not manifestation tolerant, is not verified (`not-verified-dfu`).
- **Read protection.** nanoflash never sends the command that removes it: the chip would erase
  its whole flash.
- **Reset.** The leave command makes the chip start the application. When the board stays in its
  bootloader after a good flash, the warning `reset-failed` tells to press the reset button.
- **Detach.** A board with a run-time interface (protocol `0x01`) can be detached into the DFU
  mode. Windows cannot reset the USB bus, so the error asks for the DFU mode by hand.
- **Chip.** DfuSe has no command that gives the chip identifier. `detect` reports the chip `stm32`
  (`dfu` for a DFU 1.1 device) and the size of the flash that the layout string of the device
  gives, with its USB identity and serial number. The chip of a flash is the one of the manifest.
- **Browser.** The module `dfu` of the browser package flashes and detects a board over WebUSB
  (control transfers only). The page asks for the device with `navigator.usb.requestDevice`, inside
  a click. See [Flash a DFU board](../how-to/flash-a-dfu-board.md#flash-from-the-browser).

## STM32 serial bootloader (AN3155)

The ROM of an STM32 has a bootloader that speaks the protocol of AN3155 on USART pins, when BOOT0
is high during a reset. The guide [Flash an STM32 over its serial
bootloader](../how-to/flash-an-stm32-over-serial.md) has the steps. Nobody has tested it on a real
board.

- **DFU or serial.** USB DFU suits a chip whose ROM has a USB bootloader, such as the STM32F4. The
  ROM of the STM32F103 has none: use `stm32-serial`.
- **Chips.** The bootloader gives a device identifier, which several chips share. `detect` and the
  report name the family.

  | Device identifier | Reported chip | Chips | Flash at most | Page |
  | --- | --- | --- | --- | --- |
  | `0x412` | `stm32f103` | STM32F101, F102, F103, low density | 32 KiB | 1 KiB |
  | `0x410` | `stm32f103` | STM32F101, F102, F103, medium density | 128 KiB | 1 KiB |
  | `0x414` | `stm32f103` | STM32F101, F103, high density | 512 KiB | 2 KiB |
  | `0x430` | `stm32f103` | STM32F101, F103, XL density | 1024 KiB | 2 KiB |
  | `0x418` | `stm32f105` | STM32F105, F107 | 256 KiB | 2 KiB |
  | `0x420` | `stm32f100` | STM32F100, low and medium density | 128 KiB | 1 KiB |
  | `0x428` | `stm32f100` | STM32F100, high density | 512 KiB | 2 KiB |
  | `0x413` | `stm32f407` | STM32F405, F407, F415, F417 | 1024 KiB | Sectors |
  | `0x423` | `stm32f401` | STM32F401, B and C | 256 KiB | Sectors |
  | `0x433` | `stm32f401` | STM32F401, D and E | 512 KiB | Sectors |
  | `0x458` | `stm32f410` | STM32F410 | 128 KiB | Sectors |
  | `0x431` | `stm32f411` | STM32F411 | 512 KiB | Sectors |
  | `0x441` | `stm32f412` | STM32F412 | 1024 KiB | Sectors |
  | `0x421` | `stm32f446` | STM32F446 | 512 KiB | Sectors |
  | `0x463` | `stm32f413` | STM32F413, F423 | 1536 KiB | Sectors |

  The sectors of the STM32F4 are four of 16 KiB, one of 64 KiB, then sectors of 128 KiB. The
  STM32F42x, F43x, F469 and F479 are not supported: their second bank numbers its sectors in
  another way.
- **Line.** 115200 baud by default (`--baud-rate`), 8 data bits, even parity.
- **Reset.** `none` (the user starts the bootloader) or `custom` (a board that connects DTR and
  RTS). The default is `none`.
- **Erase.** The backend erases the pages of each image, the last one whole, with `Erase` or
  `Extended Erase`, and checks that the first 256 bytes of each page are blank. It never sends the
  mass erase. A layout in which another partition starts in the last page of an image is refused
  before the first erase.
- **Verify.** `Read Memory` reads the flash back.
- **Start.** `Go` starts the application without a reset. `detect` does not start it. After a
  failed flash that erased or wrote, the board stays in its bootloader.
- **Protections.** With the read protection, nanoflash connects, and refuses every other
  operation. It never removes the read protection or a write protection.
- **Browser.** The module `stm32-serial` flashes and detects a board over Web Serial.

## FLIP v1 (ATmega16U2 USB bridge)

The ATmega16U2 USB-to-serial bridge of Arduino boards uses the FLIP v1 protocol of Atmel doc7618 in
its DFU bootloader. It shows the USB device `03eb:2fef` in the DFU mode and the guide
[Flash an ATmega16U2](../how-to/flash-an-atmega16u2.md) has the steps. ATmega8U2 and ATmega32U2 are
not supported yet.

- The device is a USB device, found by its USB identity `03eb:2fef`. The functions are `flash_usb`,
  `read_usb` and `detect_usb` in the library, and `nanoflash flash`, `read` and `detect` call them
  for a board with the protocol `flip` (`--usb-device` or `detect --protocol flip`). `run` refuses
  such a board.
- **Entering DFU mode.** Short the RESET pad of the ATmega16U2 to GND, connect USB, and release the
  short. nanoflash cannot reset the application into FLIP DFU mode, so `reset = "none"` is the only
  value that the protocol accepts.
- **Chip and flash.** `detect` reports `chip atmega16u2`, 16 KiB of flash, `writable to 0x3000` and
  the USB identity. The 12 KiB application region starts at 0 and the 4 KiB bootloader starts at
  `0x3000`.
- **Erase.** FLIP has only a full chip erase of the 12 KiB application region, no page erase. The
  backend erases that region before writing, and refuses an erase entry that is not the full
  region. A layout with another partition in the application region that no image writes is
  refused before the first erase. `--erase-all` is limited to the application region. The
  bootloader is never erased or written.
- **Verify.** The backend reads every 128-byte page back and compares it. A refused read is a
  device error with the page address and the reported status. The Arduino bootloader allows reads
  before an erase and reports `dfuIDLE` after an upload; the Atmel factory bootloader is read
  protected until its first full chip erase.
- **Reset.** The application starts with the 5-byte jump command `04 03 01 00 00` followed by an
  empty `DFU_DNLOAD`. After a failed erase, write or verification, the board stays in its
  bootloader instead of starting a partly written application, so another `flash` can run without
  finding the RESET pads. When a good flash does not leave the bootloader, the warning
  `reset-failed` tells to unplug the board and plug it in again.
- **Browser.** The module `flip` of the browser package flashes and detects an ATmega16U2 over
  WebUSB, with the same engine compiled to WebAssembly and the same JSON manifest. The chooser
  filters only the bootloader device `03eb:2fef`; `application-devices` is not used because
  nanoflash cannot detach the application. It has no `read`: back up the firmware with the command
  first.

## PICOBOOT (Raspberry Pi Pico and Pico 2)

The boot ROM of the RP2040 (`2e8a:0003`) and of the RP2350 (`2e8a:000f`) shows a USB device in
BOOTSEL mode, with an interface that speaks PICOBOOT over two bulk endpoints. The guides [Flash a
Raspberry Pi Pico](../how-to/flash-an-rp2040-board.md) and [Flash an RP2350
board](../how-to/flash-an-rp2350-board.md) have the steps.

- The device is a USB device, found by its USB identity. The functions are `flash_usb`, `read_usb`,
  `detect_usb` and `detect_picoboot` in the library, and `nanoflash flash`, `read` and `detect` call
  them for a board with the protocol `picoboot` (`--usb-device`). `run` refuses such a board.
- **Entering BOOTSEL mode.** Hold the button BOOTSEL while you plug the board in. nanoflash cannot
  start this mode, so the only reset is `none`.
- **Chip.** The backend reads the version of the boot ROM, which tells the chip and its revision. On
  the RP2350, a message also gives the package and the identifier of the chip. The boot ROM of the
  revision A2 does not tell the package (erratum RP2350-E23).
- **Flash size.** The boot ROM does not tell it. The size of the layout is used. Before the first
  erase, nanoflash compares the flash with itself and refuses a chip that repeats itself before the
  end of the plan. An erased chip does not show its size.
- **Base address.** The flash is at `0x10000000`. A layout with another `base-address` is refused.
- **Erase.** The erase unit is a sector of 4 KiB, and the last sector of an image is erased whole. A
  layout in which another partition starts in that sector is refused before the first erase.
  `--erase-all` erases the flash that the layout describes.
- **Limit.** On the RP2040, the backend stops at 16 MiB, the end of its flash addresses. The boot ROM
  of the RP2350 lets PICOBOOT use the size that `FLASH_DEVINFO` in the OTP memory gives:
  16 MiB from `0x10000000` by default, 32 MiB at most. The backend reports it as `writable_to`. The
  partition table of the RP2350 can forbid more: the backend does not read it, and the boot ROM then
  answers `PICOBOOT_NOT_PERMITTED`. The backend does not write the OTP memory.
- **Verify.** The backend reads the flash back and compares it. The boot ROM of the RP2040 does not
  tell that an erase failed, so the backend also reads the sectors back after each erase of this chip.
- **Reset.** `REBOOT` starts the application of an RP2040. `REBOOT2` starts the application of an
  RP2350, as a flash update after a good flash: with an A/B pair of partitions, the boot ROM prefers
  the slot that was written. When the board does not take the command after a good flash, the warning
  `reset-failed` tells it.
- **Browser.** The module `picoboot` flashes and detects a board over WebUSB.

## UF2 (Raspberry Pi Pico, Feather nRF52840, TinyUF2)

A UF2 bootloader shows a FAT drive. nanoflash writes one UF2 file to it and the board restarts. The
guide [Flash a UF2 board](../how-to/flash-a-uf2-board.md) has the steps.

- UF2 is not a backend of the `Backend` trait: the bootloader restarts after the last block of one
  file, so there is no sequence of erase, write and verify. The command is `flash_uf2` in the
  library, and `nanoflash flash` calls it for a board with the protocol `uf2`.
- **Not verified.** The bootloader has no read-back. The drive that goes away after the copy is
  the only sign that every block arrived. The report says that the bootloader accepted the file,
  `verified` is `false`, and the warning `not-verified-uf2` tells why.
- **Erase.** There is no erase command. An erase entry of the manifest becomes blocks of `0xFF`.
  `--erase-all` is refused.
- **Blocks.** The file has blocks of 256 bytes at addresses that are multiples of 256, with the
  family number of the chip. A file of the memory map has the base address of the flash plus the
  offset of each image.
- **Families.** The chip of the board selects the family:

  | `chip =` | Family | Addresses |
  | --- | --- | --- |
  | `rp2040` | `0xe48bff56` | Memory map, flash from `0x10000000` |
  | `nrf52840` | `0xada52840` | Memory map |
  | `nrf52833` | `0x621e937a` | Memory map |
  | `samd21` | `0x68ed2b88` | Memory map |
  | `samd51` | `0x55114460` | Memory map |
  | `esp32-s2` | `0xbfdd4eee` | Application: one image from address 0 |
  | `esp32-s3` | `0xc47e5767` | Application: one image from address 0 |
  | `esp32-p4` | `0x3d308e94` | Application: one image from address 0 |
  | `esp32-s31` | `0x3101f7c1` | Application: one image from address 0 |

  The RP2350 is not in the table: use the protocol `picoboot`, which reads its UF2 files and verifies
  what it writes. The RP2040 takes both protocols. `chip = "uf2:0x<family>"` names a family that the table lacks, with addresses of the
  memory map from 0.
- **Application families.** TinyUF2 on an Espressif chip writes every file to the partition
  `ota_0` and ignores the addresses of the blocks: the file holds one image from address 0.
  nanoflash refuses a board of such a family with more than one image or with an erase entry. With
  a layout, the image must be in the partition with the role `update` and the slot 0 (`ota_0`).
- **Erase unit.** The erase unit is 8 KiB on the SAMD51 and 4 KiB on the other families.
  nanoflash refuses an image, a part of a UF2 image or an erase entry whose segment starts
  elsewhere, and an erase entry whose start or size is not a multiple of the unit. A family that
  is not padded (see **Padding**) needs a segment to start on the block of 256 bytes only. A
  family given as a number takes one segment.
- **Padding.** The RP2040 and the SAMD51 lose the bytes around a block, so nanoflash pads each
  segment with `0xFF` to the end of its last erase unit. The RP2040 boot ROM erases the 4 KiB
  sector of a block at the first block of each group of 16 block numbers (`_write_uf2_page` in
  `bootrom/virtual_disk.c`). The SAMD51 bootloader erases a block of 8 KiB at the first row that
  differs (`src/flash_samd51.c`). The other families keep the bytes that the file does not hold,
  and nanoflash does not pad them to the erase unit: the Adafruit bootloader of the nRF52 and
  TinyUF2 patch a block into a cached page (`src/flash_nrf5x.c`,
  `ports/espressif/boards/board_flash.c`), and the SAMD21 bootloader writes one row of 256 bytes
  for each block (`src/flash_samd21.c`). On every family the bootloader writes whole blocks, so
  the rest of the last block of a segment is `0xFF`. With a layout, nanoflash refuses a file whose
  padding or last block reaches another partition. A family given as a number is not padded, and
  nanoflash cannot check what its bootloader erases after the image.
- **Gaps.** A UF2 file that you use as an image can have gaps. Through a UF2 drive nanoflash copies
  only the blocks of the file, so a gap stays as it is on the board, except the padding above and
  the rest of the last block of a segment, which is `0xFF`. For every other protocol the image is
  flat and the gaps are written as `0xFF`.
- **The drive.** `INFO_UF2.TXT` names the board. The start of its `Board-ID` gives the chip
  (`RPI-RP2` is the RP2040, `ESP32S3-` the ESP32-S3), and nanoflash refuses a board of another
  chip with `wrong-chip`. On Linux, macOS and Windows the command looks at the FAT drives that the
  system mounted, or at the directory of `--volume`.
- **Entering the bootloader.** The Pico needs BOOTSEL held while it is plugged in. The Feather
  needs two presses of reset. The reset `uf2-touch-1200` touches the serial port at 1200 baud and
  waits up to 10 seconds for the drive: use it only for firmware that restarts into the bootloader
  at that rate.
- **Browser.** A browser cannot write to the drive. The browser package builds the file
  (`buildUf2`, in the module `uf2`) and offers it as a download.
- **Examples.** The manifests of the
  [examples](https://github.com/AlixANNERAUD/nanoflash/tree/main/examples/uf2-boards) are checked
  against a directory that acts as a drive, and the ESP32-S3 with TinyUF2 against the files of its
  release. Hardware steps are in the guide.

## SAM-BA (Arduino Nano 33 BLE, SAMD21)

- A 1200-baud touch on the port of the sketch starts the bootloader, which appears as another USB
  device. The Nano 33 BLE goes from `2341:805a` to `2341:005a`. nanoflash waits up to 15 s for it.
- nanoflash writes and checks the images with CRC-16, then resets into the application.
- The bootloader at the start of flash is never written. `writable_from` is `0x10000` on the Nano
  33 BLE and `0x2000` on the SAMD21 boards.
- The SAMD21 bootloader erases more than it writes. [What `flash` erases](../explanation/checks-before-erase.md#sam-ba) describes it.
- `--baud-rate` is ignored.
- `nanoflash read` reads the flash of the SAMD21 boards with the `R` command and checks every block
  of 4 KiB with `Z`. The bootloader of the Nano 33 BLE has no read command, as the disassembly of
  its binary shows (not checked on a real board, see [Back up the
  flash](../how-to/back-up-the-flash.md#why-the-nano-33-ble-cannot-read)): `read` refuses it.

## AVR (Arduino Uno, Nano, Mega 2560, Leonardo, Nano Every)

- Arduino's AVR boards take the `.hex` file that the Arduino IDE builds.
- **STK500v1** (Uno, Nano, Pro Mini): a pulse on DTR resets the board into Optiboot or the older
  ATmegaBOOT. nanoflash tries 115200 baud, then 57600 (the old Nano bootloader).
- **STK500v2** (Mega 2560): the same pulse resets the board into the wiring bootloader, at 115200
  baud only. It never erases above `0x3BFFF`, so the application ends at `0x3C000`, and its erase
  order limits the order of the images ([What `flash` erases](../explanation/checks-before-erase.md#avr)).
- **AVR109** (Leonardo, Micro, Pro Micro): a 1200-baud touch starts Caterina, which shows up on its
  own port (`2341:8036` becomes `2341:0036` on a Leonardo). Caterina goes back to the sketch 8 s
  after the touch, so nanoflash waits 7 s for it natively and 5 s in the browser.
  `--baud-rate` is ignored.
- **JTAG2UPDI** (Nano Every): a 1200-baud touch starts the programming firmware of the USB bridge
  (the JTAGICE MkII protocol over UPDI, on the same USB identity). The host uses 115200 baud, which
  `--baud-rate` does not change, and 128-byte flash pages for the ATmega4809. There is no
  bootloader: the whole 48 KiB is writable, `writable_to` is `0xC000`, and a page is erased before
  it is written. A bridge that starts at 19200 baud (a stock jtag2updi) is not supported.
  `CMND_SIGN_ON` is tried up to 10 times, as avrdude does. After the flash, nanoflash sends
  `CMND_LEAVE_PROGMODE`, `CMND_GO` and `CMND_SIGN_OFF` and waits 500 ms, because the bridge needs
  that time before a new session. If reading or checking the signature fails after entering
  programming mode, nanoflash attempts the same shutdown and reports the original error.
  A chip that is locked is reported as such. An erase of the whole
  flash is one chip erase, which also erases the EEPROM unless the EESAVE fuse is set.
- Pages are written whole and read back to check them. On the bootloader protocols, the bootloader
  at the top of the flash is never written: `writable_to` is `0x7E00` on an Uno with Optiboot.
- The bootloaders have no usable chip erase, so "erased" means "programmed with `0xFF`".
- `nanoflash read` reads the whole flash page by page, the bootloader included.

## USB identities that `detect` knows

Without `--protocol`, `detect` picks the protocol from the USB identity of the port:

| USB identity | Protocol |
| --- | --- |
| Uno: `2341:0043`, `2341:0001`, `2a03:0043`, `2341:0243`, `2341:006a` and kin | `stk500v1` |
| Mega 2560: `2341:0010`, `2341:0042` and their `2a03` and `02xx` variants | `stk500v2` |
| Leonardo, Micro and other ATmega32U4 boards: `2341:8036`, `2341:0036` and kin, with Adafruit's and SparkFun's | `avr109` |
| Nano Every: `2341:0058` | `jtag2updi` |
| Any other product of vendor `0x2341` | `samba` |
| Vendor `0x303a` | `espressif` |

These are serial ports. `detect` looks for a USB device with `--usb-device`, `--protocol dfu`
(`0483:df11`), `--protocol picoboot` (`2e8a:000f` or `2e8a:0003`) or `--protocol flip` (`03eb:2fef`). With
`--usb-device` and no `--protocol`, `03eb:2fef` selects `flip`, `2e8a:000f` and `2e8a:0003` select
`picoboot`, and any other identity selects `dfu`.

A Nano or a Pro Mini behind a serial bridge (FTDI, CH340), and an STM32 behind any serial adapter
(`stm32-serial`), have no known identity: pass
`--protocol`, or a board manifest whose board lists no devices.
