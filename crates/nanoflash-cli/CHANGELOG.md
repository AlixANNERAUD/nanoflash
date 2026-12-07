# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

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
