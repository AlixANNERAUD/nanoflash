# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.4.1](https://github.com/AlixANNERAUD/nanoflash/compare/nanoflash-cli-v0.4.0...nanoflash-cli-v0.4.1) - 2026-12-28

### Fixed

- *(cli)* show the first lines of the start after monitor --reset ([#108](https://github.com/AlixANNERAUD/nanoflash/pull/108))

## [0.4.0](https://github.com/AlixANNERAUD/nanoflash/compare/nanoflash-cli-v0.3.5...nanoflash-cli-v0.4.0) - 2026-12-28

### Added

- *(flash)* [**breaking**] compare the partition table of the chip before the first erase ([#99](https://github.com/AlixANNERAUD/nanoflash/pull/99))

## [0.3.5](https://github.com/AlixANNERAUD/nanoflash/compare/nanoflash-cli-v0.3.4...nanoflash-cli-v0.3.5) - 2026-12-28

### Added

- *(cli)* flash several boards with repeated --port ([#84](https://github.com/AlixANNERAUD/nanoflash/pull/84))
- *(cli)* flash every suitable port with --all-ports ([#85](https://github.com/AlixANNERAUD/nanoflash/pull/85))
- *(cli)* flash, read and detect an STM32 over its serial bootloader ([#94](https://github.com/AlixANNERAUD/nanoflash/pull/94))

### Documentation

- describe the serial bootloader of the STM32 ([#96](https://github.com/AlixANNERAUD/nanoflash/pull/96))

## [0.3.4](https://github.com/AlixANNERAUD/nanoflash/compare/nanoflash-cli-v0.3.3...nanoflash-cli-v0.3.4) - 2026-12-26

### Added

- *(picoboot)* write, check and start the RP2040 ([#81](https://github.com/AlixANNERAUD/nanoflash/pull/81))

### Documentation

- describe the current board families and their tests ([#79](https://github.com/AlixANNERAUD/nanoflash/pull/79))
- describe the RP2040 over PICOBOOT ([#82](https://github.com/AlixANNERAUD/nanoflash/pull/82))

## [0.3.3](https://github.com/AlixANNERAUD/nanoflash/compare/nanoflash-cli-v0.3.2...nanoflash-cli-v0.3.3) - 2026-12-26

### Added

- *(cli)* flash, read and detect an ATmega16U2 over FLIP ([#71](https://github.com/AlixANNERAUD/nanoflash/pull/71))

### Fixed

- *(web)* keep the continuous integration green with Rust 1.101 ([#68](https://github.com/AlixANNERAUD/nanoflash/pull/68))

## [0.3.2](https://github.com/AlixANNERAUD/nanoflash/compare/nanoflash-cli-v0.3.1...nanoflash-cli-v0.3.2) - 2026-12-23

### Added

- *(cli)* flash, read and detect an RP2350 over PICOBOOT ([#52](https://github.com/AlixANNERAUD/nanoflash/pull/52))

### Documentation

- *(picoboot)* describe flashing an RP2350 board ([#54](https://github.com/AlixANNERAUD/nanoflash/pull/54))
- *(web)* say that Firefox 151 has Web Serial ([#59](https://github.com/AlixANNERAUD/nanoflash/pull/59))

## [0.3.1](https://github.com/AlixANNERAUD/nanoflash/compare/nanoflash-cli-v0.3.0...nanoflash-cli-v0.3.1) - 2026-12-23

### Added

- *(cli)* run a script against the serial output with --expect ([#34](https://github.com/AlixANNERAUD/nanoflash/pull/34))

### Changed

- *(cli)* use the clock of the library in the monitor ([#33](https://github.com/AlixANNERAUD/nanoflash/pull/33))

### Documentation

- link the project page ([#21](https://github.com/AlixANNERAUD/nanoflash/pull/21))
- *(web)* describe flashing a DFU board from the browser ([#23](https://github.com/AlixANNERAUD/nanoflash/pull/23))
- *(cli)* document scripted sessions with --expect ([#37](https://github.com/AlixANNERAUD/nanoflash/pull/37))

### Miscellaneous

- *(cli)* test the scripts of --expect ([#35](https://github.com/AlixANNERAUD/nanoflash/pull/35))

## [0.3.0](https://github.com/AlixANNERAUD/nanoflash/compare/nanoflash-cli-v0.2.0...nanoflash-cli-v0.3.0) - 2026-12-14

### Added

- *(cli)* [**breaking**] create a run on the server and follow its output
- *(cli)* resume the output of a remote run after a cut
- *(cli)* forward standard input lines to a remote run
- *(cli)* cancel the remote run on a signal
- *(cli)* say when the server cut the output of a remote run
- *(cli)* send the bytes of a pipe unchanged with --raw
- *(cli)* accept --raw with --remote
- *(cli)* send the keys of a terminal with run --remote --raw
- *(cli)* show the unfinished line after a silence with --json and --raw
- *(cli)* read Espressif chips through the flasher stub
- *(cli)* build UF2 files with image build
- *(cli)* flash UF2 boards through a drive
- *(cli)* flash DFU boards over USB
- *(cli)* read and detect DFU devices over USB

### Changed

- *(cli)* give the remote client a method and an accepted type
- *(cli)* read the input of a remote run from a byte source
- *(cli)* pass the parsed options to the commands
- *(cli)* encode the remote requests with percent-encoding

### Documentation

- make the last wording of the follow-up exact
- describe the drop of waiting input exactly in every page
- *(cli)* describe --raw of run for a terminal, a pipe and --remote
- name the timeout step of a replay and the cut of a long line
- make the texts of partial lines exact and wrap them
- describe UF2 support in the reference and the design
- describe how to flash a DFU board

### Fixed

- *(cli)* write an argument error of run --json as one JSON line
- *(cli)* give up after 300 seconds of waits, not 301
- *(cli)* let the handler of a signal decide how the command ends
- *(cli)* print the notes of the input forwarder through the printer lock
- *(cli)* send the input again while the run is queued
- *(cli)* count only the input tries that wrote nothing
- *(cli)* print one result when a signal arrives before the end of the run
- *(cli)* keep the input that the monitor reads while it waits for the port
- *(cli)* bound the input that the monitor keeps while no port is open
- *(cli)* drop all the input after the limit until the port is open
- *(cli)* cancel the run when the follow of its output fails
- *(cli)* do not send the image again when the server stops or fails
- *(cli)* do not count the cuts of connections that worked as lost patience
- *(cli)* keep one connection for the input and give the cancel 2 seconds
- *(cli)* take about:blank as a full queue, and other small fixes of the client
- *(cli)* take every ready chunk of input in one pass
- *(cli)* keep one input at most 64 KiB when ready chunks are joined
- *(cli)* add carriage returns to the JSON output of a raw terminal
- *(cli)* restore the raw terminal after a terminal error
- *(cli)* restore the raw terminal once under a lock
- *(cli)* make the idle flush of a replay independent of the clock
- *(espressif)* make the stub read follow esptool in four cases
- *(cli)* check images before the touch and refuse read and run for UF2 boards
- *(flash)* pad every UF2 segment to the erase unit
- *(cli)* choose the device kind clearly for DFU boards
- *(cli)* name a serial transcript in detect, and fix the notes of the guide

### Miscellaneous

- *(cli)* check that the released client prints the message of a 410
- *(cli)* wrap a long comment of the input forwarder
- *(cli)* check that the input after a drop is dropped too
- *(cli)* require ureq 3.6
- *(cli)* check that a closed standard input under --raw keeps the exit code
- *(cli)* check that a second restore of the terminal waits
- *(espressif)* record the reads of the flasher stub in QEMU
- lower the minimum supported Rust version of the library to 1.88

### Other

- Merge branch 't3/remote-raw-input' into integration/raw-input
- Merge branch 't3/flush-partial-line-raw-json' into integration/raw-input

## [0.2.0](https://github.com/AlixANNERAUD/nanoflash/compare/nanoflash-cli-v0.1.4...nanoflash-cli-v0.2.0) - 2026-12-08

### Added

- *(cli)* add the read command
- [**breaking**] mark the enums that grow as non_exhaustive

### Fixed

- *(cli)* leave no file after a signal and check the output first
- *(cli)* name the temporary file of a read .nanoflash-read-*
- *(cli)* exit 2 for an error class that the command does not know

### Miscellaneous

- replay the recorded reads
- *(qemu)* read the flash back through the ROM loader

## [0.1.4](https://github.com/AlixANNERAUD/nanoflash/compare/nanoflash-cli-v0.1.3...nanoflash-cli-v0.1.4) - 2026-12-07

### Added

- *(cli)* end a monitor with a text, a failure text or a time limit
- *(cli)* add the HTTP client of the remote mode
- *(cli)* run an image on a hardware test server
- *(cli)* add --remote to nanoflash run
- *(cli)* end a remote run with exit code 6 on a signal

### Changed

- *(cli)* format the sentences of flash from a summary
- *(cli)* check the end conditions of --remote as the local run does

### Documentation

- fix the wording of Ctrl-C, signals, the time limit and the replay
- say which code a blocked command ends with; shorten the held-run timeout in tests

### Fixed

- *(cli)* check the transcript of a replay that ended with a result
- *(cli)* never pass a run that has no device or that was stopped
- *(cli)* show the result of a run after the check of its replay
- *(cli)* do not send again after a 503 without --queue-wait
- *(cli)* build and test the remote module without the feature remote
- *(cli)* write the result note of a remote run as the local run writes it
- *(cli)* refuse a target name that is not a safe path segment
- *(cli)* replace control characters in the text that the server sends
- *(cli)* use the proxy of the environment only for https addresses
- *(cli)* wait at least one second before sending again after a 503
- *(cli)* check a line of the stream before the JSON mode writes it
- *(cli)* exit with 2 for a 408 and for a success status that is not 200
- *(cli)* refuse the options of a run with --list-targets
- *(cli)* replace line feeds and direction controls in the text of the server
- *(cli)* treat 429 as a full queue in the remote mode
- *(cli)* allow a record of exactly 1 MiB in the stream
- *(cli)* explain a zero --queue-wait without the words time limit
- *(cli)* write a failed result without a text as result: failed
- *(cli)* keep the result of a signal last and unique
- *(cli)* allow 20 minutes for the queue and the flash of a remote run
- *(cli)* end the command on a signal when standard output is full
- *(cli)* add no second result when a signal follows the result of the run
- *(cli)* end a blocked command with the code that its output already says
- *(cli)* continue without a watchdog when the thread cannot start
- *(cli)* record the run result in the critical section of its write
- *(cli)* keep the code that the signal handler decided on
- *(cli)* let the watchdog claim the exit before it reads the decided code

### Miscellaneous

- *(cli)* replay runs that end on a text or on the time limit
- *(cli)* use is_multiple_of for the duration note
- *(cli)* test the remote module
- *(cli)* test nanoflash run --remote against a fake server
- *(cli)* test the end conditions and the result record of --remote
- *(cli)* use the ring provider for TLS in the remote mode
- *(cli)* use a server that closes the connection for the unreachable server test
- *(cli)* show the error output when a signal test fails and hold the run longer

## [0.1.3](https://github.com/AlixANNERAUD/nanoflash/compare/nanoflash-cli-v0.1.2...nanoflash-cli-v0.1.3) - 2026-12-07

### Miscellaneous

- update Cargo.lock dependencies

## [0.1.2](https://github.com/AlixANNERAUD/nanoflash/compare/nanoflash-cli-v0.1.1...nanoflash-cli-v0.1.2) - 2026-12-01

### Miscellaneous

- updated the following local packages: nanoflash

## [0.1.1](https://github.com/AlixANNERAUD/nanoflash/compare/nanoflash-cli-v0.1.0...nanoflash-cli-v0.1.1) - 2026-11-30

### Documentation

- install the command from crates.io
- describe the publish workflow
- the npm package is published, describe the staged publication

## [0.1.0](https://github.com/AlixANNERAUD/nanoflash/releases/tag/nanoflash-cli-v0.1.0) - 2026-11-30

### Added

- add layout check and layout write to the command line
- add flash, detect, image build and layout check --manifest to the command line
- say what was being done when the serial port fails
- read text, counted wildcards and failed opens in transcripts
- let backends protect the flash below the application and name their checksum
- add SAM-BA to the command line and the Arduino Nano 33 BLE board files
- *(flash)* report the SAMD21 erase to the end of flash as a warning
- read Intel HEX images for every protocol
- add AVR to the command line, and the Uno, Nano, Mega 2560 and Leonardo board files
- build the AVR backend into its own WebAssembly module
- take the arduino and wiring protocol names and check where a hex image starts on the command line
- resolve layouts with growing partitions for any flash size
- give growing partitions a minimum size in constants and linker regions
- resolve the layout again for the flash the chip reports
- preview a layout for a flash size from the command line
- flash ELF images on every protocol with flat segments
- turn Espressif ELF files into application images with espflash
- monitor the serial output of a board and follow it when it re-enumerates
- add nanoflash monitor
- generate the memory.x of a firmware from the board of its package
- add nanoflash run, a Cargo runner that flashes then monitors
- take the board from the Cargo package when no --board is given
- add cargo nanoflash
- decode defmt frames among serial text
- decode defmt frames in the monitor

### Changed

- parse arguments with getargs-derive
- share the role name and read grow as a 64-bit integer
- format the time of JSON lines with jiff
- share the flash call, its output and the 1200-baud refusal
- move the panic guard to its own module
- clear the frame buffer when the defmt stream ends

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
- say that the reader thread waits when its queue is full
- correct counts, feature rows, the build example and the command synopsis
- describe how to install the command from GitHub Releases
- give the Windows and Intel macOS steps and state the missing release once
- rewrite the README for new users
- state that crawlers do not read robots.txt of the site
- show a partition placed without an offset and fix a line wrap

### Fixed

- exit 1 with JSON on argument errors, survive a closed pipe, reject image directories
- keep hardware inputs across checkouts and harden the QEMU script
- reopen the device with the serial number it had
- check every image and erase entry before anything is erased
- skip the verification in secure download mode instead of failing
- detect the chip without changing the baud rate
- wait 7 s for Caterina natively and correct the baud-rate note
- warn about unwritten ELF segments in layout check and read only a prefix
- hold replayed input until an empty read and close the port that left
- report why a device that matches does not open
- never monitor an empty list of devices
- end a last line of exactly 65536 bytes with a line feed
- print an argument error of monitor as a JSON line
- allow dead code only on the variant that the run command will use
- run the terminal restore test only on Linux
- refuse a memory.x in the workspace root, where the linker looks first
- check the names of the memory regions given to the build
- remove the memory.x of an earlier build when memory is not called
- read the board manifest of a package as JSON or TOML by its content
- follow the path of a port without USB identity after run
- refuse several images for the firmware partition in run
- say where the image goes when a board has no layout and no image
- bound the frames and the stack of the defmt decoder
- name the option that the command has in the missing board message
- drop the input that waited for a device that left

### Miscellaneous

- set up the workspace, tooling and continuous integration
- give the nanoflash dependency of the command a version
- cover port selection and tighten the command line tests
- flash QEMU in download mode and add hardware-in-the-loop hooks
- move to getargs-derive 0.1.1 and Rust 1.85 for the command line
- flash arduino/BOSSA's emulated SAM-BA bootloader and compare with bossac
- flash the Arduino STK500 bootloaders emulated by simavr
- add the Uno, Nano, Mega 2560 and Leonardo to the hardware in the loop
- read the Nano layout from a fixture inside the library package
- write test files under the target directory instead of the system temporary directory
- raise the minimum Rust version to 1.95 and update dependencies
- check an oversized binary image with a 1 MiB file
- cover the panic guard of the application image with a real espflash panic
- check the 1200-baud touch of a reset with several boards
- check the terminal of run --raw on a pseudo-terminal
- name the table of the defmt stack measurement
- deploy the flasher page to GitHub Pages
- name the boards and tools that people search for in the package metadata
- add the readme to the metadata of nanoflash-cli
