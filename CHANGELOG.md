# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.4.1](https://github.com/AlixANNERAUD/nanoflash/compare/v0.4.0...v0.4.1) - 2026-12-28

### Fixed

- *(native)* do not restart an Espressif board when the monitor starts ([#106](https://github.com/AlixANNERAUD/nanoflash/pull/106))
- *(cli)* show the first lines of the start after monitor --reset ([#108](https://github.com/AlixANNERAUD/nanoflash/pull/108))
- *(espressif)* do not wait 3 seconds for GET_SECURITY_INFO on an ESP32 ([#107](https://github.com/AlixANNERAUD/nanoflash/pull/107))

## [0.4.0](https://github.com/AlixANNERAUD/nanoflash/compare/v0.3.5...v0.4.0) - 2026-12-28

### Added

- *(flash)* [**breaking**] compare the partition table of the chip before the first erase ([#99](https://github.com/AlixANNERAUD/nanoflash/pull/99))

### Fixed

- *(layout)* keep a row to end the Espressif partition table ([#100](https://github.com/AlixANNERAUD/nanoflash/pull/100))

## [0.3.5](https://github.com/AlixANNERAUD/nanoflash/compare/v0.3.4...v0.3.5) - 2026-12-28

### Added

- *(testing)* add a simulator of the STM32 serial bootloader ([#90](https://github.com/AlixANNERAUD/nanoflash/pull/90))
- *(stm32-serial)* erase, write, check and read the flash ([#92](https://github.com/AlixANNERAUD/nanoflash/pull/92))
- *(transport)* set the parity bit of a serial port ([#88](https://github.com/AlixANNERAUD/nanoflash/pull/88))
- *(manifest)* add the protocol stm32-serial ([#89](https://github.com/AlixANNERAUD/nanoflash/pull/89))
- *(cli)* flash several boards with repeated --port ([#84](https://github.com/AlixANNERAUD/nanoflash/pull/84))
- *(cli)* flash every suitable port with --all-ports ([#85](https://github.com/AlixANNERAUD/nanoflash/pull/85))
- *(stm32-serial)* connect to the serial bootloader of an STM32 ([#91](https://github.com/AlixANNERAUD/nanoflash/pull/91))
- *(flash)* flash, read and detect an STM32 over its serial bootloader ([#93](https://github.com/AlixANNERAUD/nanoflash/pull/93))

### Documentation

- describe the serial bootloader of the STM32 ([#96](https://github.com/AlixANNERAUD/nanoflash/pull/96))

### Fixed

- *(native)* say why a serial port does not open ([#83](https://github.com/AlixANNERAUD/nanoflash/pull/83))

## [0.3.4](https://github.com/AlixANNERAUD/nanoflash/compare/v0.3.3...v0.3.4) - 2026-12-26

### Added

- *(picoboot)* write, check and start the RP2040 ([#81](https://github.com/AlixANNERAUD/nanoflash/pull/81))

### Documentation

- describe the current board families and their tests ([#79](https://github.com/AlixANNERAUD/nanoflash/pull/79))
- describe the RP2040 over PICOBOOT ([#82](https://github.com/AlixANNERAUD/nanoflash/pull/82))

## [0.3.3](https://github.com/AlixANNERAUD/nanoflash/compare/v0.3.2...v0.3.3) - 2026-12-26

### Added

- *(testing)* add a FLIP device simulator ([#63](https://github.com/AlixANNERAUD/nanoflash/pull/63))
- *(flip)* erase, write, verify and read the flash ([#66](https://github.com/AlixANNERAUD/nanoflash/pull/66))
- *(manifest)* add the protocol flip ([#64](https://github.com/AlixANNERAUD/nanoflash/pull/64))
- *(flip)* connect to an ATmega16U2 ([#65](https://github.com/AlixANNERAUD/nanoflash/pull/65))
- *(flash)* flash, read and detect an ATmega16U2 over FLIP ([#69](https://github.com/AlixANNERAUD/nanoflash/pull/69))
- *(cli)* flash, read and detect an ATmega16U2 over FLIP ([#71](https://github.com/AlixANNERAUD/nanoflash/pull/71))
- *(web)* flash and detect an ATmega16U2 over WebUSB ([#74](https://github.com/AlixANNERAUD/nanoflash/pull/74))

### Fixed

- *(web)* keep the continuous integration green with Rust 1.101 ([#68](https://github.com/AlixANNERAUD/nanoflash/pull/68))
- *(dfu)* refuse an ATmega16U2 in FLIP mode ([#67](https://github.com/AlixANNERAUD/nanoflash/pull/67))
- *(dfu)* abort only when a device stays in the error state ([#73](https://github.com/AlixANNERAUD/nanoflash/pull/73))

## [0.3.2](https://github.com/AlixANNERAUD/nanoflash/compare/v0.3.1...v0.3.2) - 2026-12-23

### Added

- *(testing)* add a PICOBOOT device simulator ([#40](https://github.com/AlixANNERAUD/nanoflash/pull/40))
- *(testing)* simulate GET_INFO, the boot ROM version and REBOOT2 ([#41](https://github.com/AlixANNERAUD/nanoflash/pull/41))
- *(testing)* simulate the flash rules of the RP2350 boot ROM ([#42](https://github.com/AlixANNERAUD/nanoflash/pull/42))
- *(picoboot)* connect to the PICOBOOT interface of an RP2350 ([#46](https://github.com/AlixANNERAUD/nanoflash/pull/46))
- *(picoboot)* try a command again when its transfer fails ([#47](https://github.com/AlixANNERAUD/nanoflash/pull/47))
- *(transport)* add bulk transfers to the USB transports ([#39](https://github.com/AlixANNERAUD/nanoflash/pull/39))
- *(manifest)* add the protocol picoboot ([#45](https://github.com/AlixANNERAUD/nanoflash/pull/45))
- *(picoboot)* erase, write, verify and read the flash of an RP2350 ([#48](https://github.com/AlixANNERAUD/nanoflash/pull/48))
- *(flash)* flash, read and detect an RP2350 over PICOBOOT ([#49](https://github.com/AlixANNERAUD/nanoflash/pull/49))
- *(picoboot)* refuse a layout that is larger than the flash chip ([#50](https://github.com/AlixANNERAUD/nanoflash/pull/50))
- *(web)* flash and detect an RP2350 over WebUSB ([#53](https://github.com/AlixANNERAUD/nanoflash/pull/53))

### Documentation

- *(picoboot)* describe flashing an RP2350 board ([#54](https://github.com/AlixANNERAUD/nanoflash/pull/54))
- *(web)* say that Firefox 151 has Web Serial ([#59](https://github.com/AlixANNERAUD/nanoflash/pull/59))

### Fixed

- *(usb)* send no SET_INTERFACE for the only setting of an interface ([#44](https://github.com/AlixANNERAUD/nanoflash/pull/44))

### Miscellaneous

- *(testing)* add faults to the PICOBOOT simulator ([#43](https://github.com/AlixANNERAUD/nanoflash/pull/43))
- *(picoboot)* replay sessions of an RP2350 from USB transcripts ([#51](https://github.com/AlixANNERAUD/nanoflash/pull/51))

## [0.3.1](https://github.com/AlixANNERAUD/nanoflash/compare/v0.3.0...v0.3.1) - 2026-12-23

### Added

- *(web-usb)* add the WebUSB transport ([#25](https://github.com/AlixANNERAUD/nanoflash/pull/25))
- *(web)* add the dfu module for USB DFU devices over WebUSB ([#26](https://github.com/AlixANNERAUD/nanoflash/pull/26))
- *(transport)* add a clock and a fake serial device with a clock ([#29](https://github.com/AlixANNERAUD/nanoflash/pull/29))
- *(session)* add scripted serial sessions to the library ([#30](https://github.com/AlixANNERAUD/nanoflash/pull/30))

### Documentation

- link the project page ([#21](https://github.com/AlixANNERAUD/nanoflash/pull/21))
- *(web)* describe flashing a DFU board from the browser ([#23](https://github.com/AlixANNERAUD/nanoflash/pull/23))
- *(cli)* document scripted sessions with --expect ([#37](https://github.com/AlixANNERAUD/nanoflash/pull/37))

### Fixed

- *(layout)* refuse a partition above a partition that grows ([#55](https://github.com/AlixANNERAUD/nanoflash/pull/55))
- *(native-usb)* claim the interface of a class request on Windows ([#24](https://github.com/AlixANNERAUD/nanoflash/pull/24))

### Miscellaneous

- *(session)* test the sessions against a fake serial device ([#31](https://github.com/AlixANNERAUD/nanoflash/pull/31))
- *(web)* replay the DFU transcripts through a mocked WebUSB device ([#28](https://github.com/AlixANNERAUD/nanoflash/pull/28))

## [0.3.0](https://github.com/AlixANNERAUD/nanoflash/compare/v0.2.0...v0.3.0) - 2026-12-14

### Added

- *(uf2)* write UF2 files
- *(uf2)* read UF2 files
- *(testing)* read USB transcripts
- *(testing)* load a memory of the DFU simulator
- *(native-usb)* add the host USB transport over nusb
- *(layout)* add the uf2 protocol
- *(flash)* flash UF2 boards through a drive
- *(dfu)* check the plan of a flash against the pages of the device
- *(dfu)* erase the pages of a DfuSe device
- *(dfu)* write images and leave the DFU mode over DfuSe
- *(dfu)* download an image to a DFU 1.1 device
- *(dfu)* verify and read the flash over DFU_UPLOAD
- *(dfu)* tell the page that the backend erases for a flash offset
- *(backend)* add the errors of the flasher stub
- *(cli)* build UF2 files with image build
- *(backend)* touch at 1200 baud before a UF2 drive
- *(dfu)* add the request layer and the bounded status polling
- *(espressif)* read the flash through the flasher stub
- *(flash)* pass the option no_stub to the Espressif backend
- *(uf2)* add the table of chip families and the facade feature
- *(uf2)* read INFO_UF2.TXT and add the volume traits
- *(testing)* add a fake UF2 drive
- *(flash)* accept UF2 images for every protocol
- *(native)* find UF2 drives as directories
- *(examples)* add UF2 boards, among them the ESP32-S3 with TinyUF2
- *(web)* offer UF2 files as a download
- *(layout)* add the USB control-transfer transport
- *(testing)* replay USB transcripts
- *(testing)* record USB sessions
- *(native-usb)* add the facade feature native-usb
- *(layout)* select USB devices by interface
- *(layout)* select USB interfaces by protocol
- *(layout)* add the dfu protocol and the dfu-detach reset
- *(dfu)* parse the descriptors of a DFU device
- *(dfu)* parse DfuSe memory layout strings
- *(testing)* add a DFU device simulator
- *(testing)* simulate DfuSe and its faults in the DFU simulator
- *(dfu)* connect to a DFU device and detach an application
- *(flash)* flash, read and detect a DFU board over USB

### Changed

- *(uf2)* write the error messages with thiserror
- *(layout)* write the error messages with thiserror
- *(flash)* make PreparedImage non-exhaustive with data_regions always present
- *(flash)* make the flash sequence generic over the backend
- *(flash)* share the flash and read sequences through a Session trait
- *(flash)* write the messages of Warning and of the image errors with thiserror
- write the other library error messages with thiserror
- *(flash)* gate the UF2 variants behind the uf2 feature
- *(backend)* write the error messages with thiserror

### Documentation

- update the reference and the project guide for the stub read
- give the right reason why a fallback without reset lines fails
- describe UF2 support in the reference and the design
- describe how to flash a DFU board

### Fixed

- *(testing)* refuse a USB request above 65535 bytes in the recorder
- *(testing)* compare USB sleeps in milliseconds and shorten long divergences
- *(testing)* refuse a long USB request in the replay
- *(native-usb)* describe a reset on Windows and a stalled alternate setting
- *(native-usb)* say when a device is present but its interfaces do not match
- *(testing)* record the subclass 00 that a reopen line writes for a protocol alone
- *(cli)* check images before the touch and refuse read and run for UF2 boards
- *(native)* wait with the sleep of the drive in is_present
- *(dfu)* set the address pointer before a short block
- *(dfu)* erase again the pages of a write that failed, and name one offset per erase
- *(dfu)* detach only when no other device is in the DFU mode, and accept a device that drops the request
- *(dfu)* accept a device that is silent in dfuMANIFEST
- *(dfu)* check every page of an erase entry before the first erase
- *(dfu)* wait by time only and tolerate a stall of the status while busy
- *(dfu)* bring the device to idle before the leave command, and small checks
- *(dfu)* follow the new erase unit in a test and as_chunks in the oracle
- *(dfu)* wait for the DFU device with one deadline for all filters
- *(dfu)* refuse a one-byte last block on a page that cannot be erased
- *(dfu)* refuse a DfuSe page of 1 byte
- *(layout)* lower the erase unit of DFU to 0x80
- *(espressif)* make the stub read follow esptool in four cases
- *(flash)* accept a UF2 write error only after the whole file was handed over
- *(flash)* check where a UF2 image goes and what its file covers
- *(flash)* improve the board choice and the report of a UF2 flash
- *(flash)* pad every UF2 segment to the erase unit
- *(uf2)* harden the decoder, the family rule and the drive checks
- *(flash)* pad UF2 segments only for the families that lose the bytes around a block
- *(flash)* check the last block of every UF2 family and keep sparse files valid
- *(flash)* join touching UF2 pieces and check the base address against the unit
- *(dfu)* start the application again after a failed connect, and keep DFU mode on detect
- *(dfu)* send the bus reset to a device that did not download

### Miscellaneous

- *(testing)* run the new firmware at a bus reset after a manifestation
- *(testing)* stall an unknown DfuSe command, accept the leave from dfuIDLE
- *(testing)* add faults for a silent dfuMANIFEST and a failing open, and fix FailAfter
- *(espressif)* replay the reads of the flasher stub
- *(dfu)* check the simulator against dfu-core
- *(testing)* use the status codes of AN3156 and add write protection
- *(dfu)* check the simulator against dfu-core with more cases
- *(dfu)* write to a device that is silent from the first request in dfuMANIFEST
- *(espressif)* record the reads of the flasher stub in QEMU
- *(flash)* flash a UF2 board over a drive in memory
- *(dfu)* add STM32F411 transcripts

## [0.2.0](https://github.com/AlixANNERAUD/nanoflash/compare/v0.1.3...v0.2.0) - 2026-12-08

### Added

- *(flash)* add the read orchestration
- [**breaking**] mark ImagePlacement and ReadRange as non_exhaustive
- *(espressif)* load a flasher stub into RAM and wait for its greeting
- *(espressif)* encode READ_FLASH_SLOW
- *(backend)* read the flash through the Backend trait
- *(flash)* refuse a read early and keep the bytes when the reset fails
- *(espressif)* embed the esp-flasher-stub binaries behind the feature stub
- [**breaking**] mark the enums that grow as non_exhaustive
- *(espressif)* read the flash through the ROM loader

### Changed

- *(samba)* share the chip name normalisation
- *(espressif)* share the SPI_FLASH_MD5 query
- give the bytes a page read needs and compare chip names without allocation
- move the erase unit and the address limit next to Protocol
- *(backend)* remove Backend::protocol and name the limits of reads

### Documentation

- *(layout)* say which code calls erase_unit and address_limit
- *(espressif)* state the baud rate of the stub load and the cut MEM_END answer

### Fixed

- *(flash)* tell a read refusal before a layout that does not load
- *(flash)* refuse an unknown erase target with an erase error
- *(avr)* find the bootloader by dialect, not by protocol
- *(flash)* name the partition when a read is refused
- *(backend)* state the reason of a refused read in the error
- *(flash)* refuse a read in secure download mode before the flash size
- *(flash)* name the addresses of a fixed partition in a secure download refusal

### Miscellaneous

- *(espressif)* replay the stub loads of an ESP32-C3 and of an ESP32
- *(espressif)* cover a refused MEM_DATA, a refused second segment and the greeting budget
- *(hardware)* record reads from simavr and the SAM-BA emulator
- replay the recorded reads
- *(qemu)* read the flash back through the ROM loader

## [0.1.3](https://github.com/AlixANNERAUD/nanoflash/compare/v0.1.2...v0.1.3) - 2026-12-07

### Changed

- move layouts, manifests, tables and the transport into nanoflash-layout
- move the serial transports into nanoflash-native and nanoflash-web-serial
- move the transcripts into nanoflash-testing
- move the build script helpers into nanoflash-build
- move the backend interface and the errors into nanoflash-backend
- move the Espressif backend into nanoflash-espressif
- move the SAM-BA backend into nanoflash-samba
- move the AVR backend into nanoflash-avr
- move the flash orchestration into nanoflash-flash

### Miscellaneous

- guard the public paths of the facade

## [0.1.2](https://github.com/AlixANNERAUD/nanoflash/compare/v0.1.1...v0.1.2) - 2026-12-01

### Fixed

- *(touch)* wait for the bootloader when the sketch leaves at 1200 baud ([#12](https://github.com/AlixANNERAUD/nanoflash/pull/12))

## [0.1.1](https://github.com/AlixANNERAUD/nanoflash/compare/v0.1.0...v0.1.1) - 2026-11-30

### Documentation

- install the command from crates.io
- build the documentation of every feature on docs.rs
- the npm package is published, describe the staged publication

## [0.1.0](https://github.com/AlixANNERAUD/nanoflash/releases/tag/v0.1.0) - 2026-11-30

### Added

- add the layout model and its TOML format
- resolve layouts and check alignment, overlap and size
- report the headroom of every partition
- write Espressif partition tables
- write MBR partition tables
- generate linker regions and constants for build scripts
- make Size, ImageSize, Report and ParseError ready for a WebAssembly layer
- add the serial transport traits and transcript replay and recording
- add the native serial transport over serialport
- add the board manifest and read esp-web-tools manifests
- encode the Espressif ROM loader protocol and its chip table
- connect to the Espressif ROM loader and detect the chip
- erase, write compressed, verify and reset Espressif chips
- select the board and prepare the images a manifest flashes
- flash and detect boards through one orchestration for every backend
- add flash, detect, image build and layout check --manifest to the command line
- say what was being done when the serial port fails
- run the Espressif backend in the browser over Web Serial
- read text, counted wildcards and failed opens in transcripts
- let backends protect the flash below the application and name their checksum
- encode SAM-BA commands, Arduino's extensions and the CRC-16 check
- reset Arduino boards into their SAM-BA bootloader and detect the chip
- erase, write, verify and reset through Arduino's SAM-BA bootloaders
- flash and detect Arduino boards over SAM-BA
- build the SAM-BA backend into its own WebAssembly module
- *(flash)* report the SAMD21 erase to the end of flash as a warning
- read Intel HEX images for every protocol
- name the AVR protocols and protect the bootloader at the top of the flash
- encode the STK500v1, STK500v2 and AVR109 commands and the AVR chip table
- reset Arduino AVR boards into their bootloader and detect the chip
- write, read back, erase and reset AVR boards page by page
- flash and detect Arduino AVR boards
- add AVR to the command line, and the Uno, Nano, Mega 2560 and Leonardo board files
- build the AVR backend into its own WebAssembly module
- read growing partition sizes and a detected flash size from layout files
- resolve layouts with growing partitions for any flash size
- report the minimum and the growth of every partition
- give growing partitions a minimum size in constants and linker regions
- resolve the layout again for the flash the chip reports
- preview a layout for a flash size from the command line
- read the loadable segments of ELF images
- flash ELF images on every protocol with flat segments
- build Espressif application images from ELF files through the image source
- turn Espressif ELF files into application images with espflash
- add nanoflash monitor
- read the board of a Cargo package from its metadata
- generate the memory.x of a firmware from the board of its package
- add nanoflash run, a Cargo runner that flashes then monitors
- take the board from the Cargo package when no --board is given
- add cargo nanoflash
- decode defmt frames in the monitor

### Changed

- name the writer in every table error
- parse arguments with getargs-derive
- write MBR partition tables with mbrman
- share the 1200-baud touch between backends
- share the role name and read grow as a 64-bit integer
- use let chains, is_multiple_of and as_chunks
- mark Generated as non-exhaustive
- write the mapping of an ELF reader failure once
- name the span bound and the address field for Intel HEX and ELF images

### Documentation

- add the licences, the readme and the simplified crate layout
- describe layout checks, the layout file and the build script in the README
- describe flashing, the board manifest and the new modules
- describe the browser package in the README and AGENTS.md
- document the SAM-BA backend and what its erases take
- describe the AVR backend, its bootloaders and their licences
- say bootloaders are built for the flash size, document the report fields of detect layouts
- correct the bootloader size and name the temporary directory per system
- name the HAL memory.x files and fix the old INCLUDE way
- describe the refusals, the path fallback and the options of run
- add a Nano 33 BLE example built and flashed with cargo run
- describe the link-time check of the generated memory.x
- state that memory needs every binary of the package to link memory.x
- install the command from the repository until the first registry release
- correct counts, feature rows, the build example and the command synopsis
- describe how to install the command from GitHub Releases
- give the Windows and Intel macOS steps and state the missing release once
- move the design and the prior art into explanation pages
- rewrite the README for new users
- state that crawlers do not read robots.txt of the site
- show a partition placed without an offset and fix a line wrap

### Fixed

- reject tables ESP-IDF refuses and name the true cause in table errors
- name every overlap and the cause of a failed remaining size, print build errors like the command
- avoid a let chain, which Rust 1.85 does not support
- keep the port identity on Windows and decouple write timeouts
- let the backend choose the reset of esp-web-tools builds without a serial type
- bound each SYNC try to a small byte budget
- build on Rust 1.85 and name the partition in table warnings
- name the image in verification failures and report failed resets
- reopen the device with the serial number it had
- start a new SLIP decoder once the line is quiet after SYNC
- check every image and erase entry before anything is erased
- skip the verification in secure download mode instead of failing
- scale the timeout of each compressed block with what it inflates to
- mark Chip as non-exhaustive, since new Espressif chips will be added
- detect the chip without changing the baud rate
- cap custom reset waits at 10 s and skip a byte order mark in manifests
- write the ESP32 uncompressed, its ROM programs 32 KiB after each compressed image
- bound every Web Serial wait and check each web module by name
- *(web)* take a new reader after a break, framing, parity or overrun error
- *(web)* reopen a device among closed ports, new port objects first
- retry an empty version line and keep the touch for vendor-only bootloader filters
- *(flash)* name the erase entry that stops short of the end of flash, and let empty entries through
- *(samba)* name the reset that ran when no bootloader appears, and refuse commands before connecting
- *(table)* name a partition in the unreachable MBR encoding error
- match the Arduino AVR identities to boards.txt
- follow the Mega 2560 bootloader's sequential erase
- stop Mega 2560 writes where its bootloader stops erasing
- check the Mega 2560's erase order over the whole flash before erasing
- let only a bootloader at the top of the flash shorten --erase-all
- refuse Intel HEX records that cross 64 KiB and allocate fallibly
- tell a misplaced Intel HEX image apart from an invalid one
- wait 5 s for Caterina and tell how to catch it for a first grant
- wait 7 s for Caterina natively and correct the baud-rate note
- require ascending fixed offsets in layouts that detect the flash size
- explain that a flash size needs a layout with size = detect
- bound the section names read from ELF images
- name at most 16 skipped ELF segments
- warn about unwritten ELF segments in layout check and read only a prefix
- gate ELF reading with two function bodies and test application image edge cases
- report why a device that matches does not open
- refuse a memory.x in the workspace root, where the linker looks first
- check the names of the memory regions given to the build
- remove the memory.x of an earlier build when memory is not called
- read the board manifest of a package as JSON or TOML by its content
- find the Cargo.toml from a relative start directory
- fail the link when another memory.x shadows the generated one
- sort the ELF segments in place so that the input sizes no allocation
- report NotFound when the port of a failed open is gone

### Miscellaneous

- set up the workspace, tooling and continuous integration
- check resolution on layouts valid by construction
- read the generated tables back with gen_esp32part.py and sfdisk
- test each table feature alone and build with the minimum supported Rust version
- check the checksum and sequence of every compressed block
- move to getargs-derive 0.1.1 and Rust 1.85 for the command line
- flash arduino/BOSSA's emulated SAM-BA bootloader and compare with bossac
- flash the Arduino STK500 bootloaders emulated by simavr
- read the Nano layout from a fixture inside the library package
- wrap the source notes and doc comments of the AVR backend and the Intel HEX decoder
- write test files under the target directory instead of the system temporary directory
- raise the minimum Rust version to 1.95 and update dependencies
- check the 1200-baud touch of a reset with several boards
- strengthen the tests of the Cargo package module
- deploy the flasher page to GitHub Pages
- name the boards and tools that people search for in the package metadata
