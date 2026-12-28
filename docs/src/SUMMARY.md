# Summary

[Flash ESP32, Arduino, STM32 and RP2350 boards from Rust and the browser](introduction.md)

# Tutorials

- [Flash your first ESP32-S3](tutorials/flash-esp32-s3.md)
- [Flash and monitor a Nano 33 BLE with cargo run](tutorials/cargo-run-nano-33-ble.md)
- [Add a flash button to a web page](tutorials/flash-button.md)

# How-to guides

- [Install nanoflash](how-to/install.md)
- [Write a layout file](how-to/write-a-layout.md)
- [Write a board manifest](how-to/write-a-board-manifest.md)
- [Check a layout and write its table](how-to/check-a-layout.md)
- [Flash a board](how-to/flash-a-board.md)
- [Flash a UF2 board](how-to/flash-a-uf2-board.md)
- [Flash a DFU board](how-to/flash-a-dfu-board.md)
- [Flash an STM32 over its serial bootloader](how-to/flash-an-stm32-over-serial.md)
- [Flash a Raspberry Pi Pico (RP2040)](how-to/flash-an-rp2040-board.md)
- [Flash an RP2350 board](how-to/flash-an-rp2350-board.md)
- [Flash an ATmega16U2](how-to/flash-an-atmega16u2.md)
- [Erase the flash](how-to/erase-the-flash.md)
- [Back up the flash](how-to/back-up-the-flash.md)
- [Build one flash image](how-to/build-a-flash-image.md)
- [Monitor the serial output](how-to/monitor-the-serial-output.md)
- [Script a serial session](how-to/script-a-serial-session.md)
- [Decode defmt logs](how-to/decode-defmt.md)
- [Flash and monitor with cargo run](how-to/use-the-cargo-runner.md)
- [Generate memory.x and layout constants](how-to/generate-memory-x.md)
- [Migrate from esptool, bossac or avrdude](how-to/migrate.md)
- [Use the browser package](how-to/use-the-browser-package.md)
- [Use the flasher page](how-to/use-the-flasher-page.md)
- [Run a hardware test server](how-to/run-a-hardware-test-server.md)
- [Release and publish](how-to/release-and-publish.md)
- [Run the hardware tests](how-to/run-hardware-tests.md)
- [Develop and contribute](how-to/develop.md)

# Reference

- [Layout file](reference/layout-file.md)
- [Board manifest](reference/board-manifest.md)
- [Command line](reference/command-line.md)
- [Test server interface](reference/test-server-api.md)
- [Errors and warnings](reference/errors.md)
- [Supported boards and protocols](reference/supported-boards.md)
- [Hardware validation](reference/hardware-validation.md)
- [Library](reference/library.md)
- [Build and cargo features](reference/build-and-cargo.md)
- [Browser API](reference/browser-api.md)
- [Release archives](reference/release-archives.md)

# Explanation

- [How nanoflash works](explanation/how-it-works.md)
- [Checks before the first erase](explanation/checks-before-erase.md)
- [Growable partitions](explanation/growable-partitions.md)
- [How the generated memory.x is protected](explanation/memory-x.md)
- [The serial monitor and defmt](explanation/monitor.md)
- [Browser support and security](explanation/browser-security.md)
- [How nanoflash is tested](explanation/testing.md)
- [Design decisions](explanation/design-decisions.md)
- [Prior art and licences](explanation/prior-art.md)
